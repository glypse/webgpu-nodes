//! The library's sources: one `.wgn` file per group under `groups/<family>/`,
//! built in dependency order.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use group_text::build_after;
use shader_graph::graph::GroupEntry;

use crate::build::BuiltGroup;

pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("groups")
}

/// Every source file under `dir`, sorted.
pub fn files(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    collect(dir, &mut found)?;
    found.sort();
    Ok(found)
}

fn collect(dir: &Path, found: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir).with_context(|| dir.display().to_string())? {
        let path = entry?.path();
        if path.is_dir() {
            collect(&path, found)?;
        } else if path.extension().is_some_and(|e| e == "wgn") {
            found.push(path);
        }
    }
    Ok(())
}

/// Builds every source under `groups/`. A file builds once the groups it calls
/// have, so each pass builds the files whose calls are all built; a pass that
/// builds nothing reports the errors of what is left.
pub fn build_all() -> Result<Vec<BuiltGroup>> {
    let mut pending = Vec::new();
    for path in files(&root())? {
        let text = fs::read_to_string(&path).with_context(|| path.display().to_string())?;
        pending.push((path, text));
    }
    let mut built: Vec<GroupEntry> = Vec::new();
    loop {
        let before = pending.len();
        let mut waiting = Vec::new();
        let calls: Vec<(PathBuf, String)> = pending
            .iter()
            .map(|(path, _)| (path.clone(), call_name(path)))
            .collect();
        for (path, text) in pending {
            // A call to a group still to build would resolve to the library's
            // version of it, so the caller waits for that group.
            let on_pending = calls
                .iter()
                .any(|(other, name)| *other != path && text.contains(&format!("{name}(")));
            if on_pending {
                waiting.push((path, text, Vec::new()));
                continue;
            }
            match build_after(&text, &built) {
                Ok(file) => built.push(one_group(&path, file.entries)?),
                Err(errors) => waiting.push((path, text, errors)),
            }
        }
        if waiting.is_empty() {
            break;
        }
        if waiting.len() == before {
            let problems: Vec<String> = waiting
                .iter()
                .map(|(path, _, errors)| {
                    let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
                    format!("{}:\n{}", path.display(), lines.join("\n"))
                })
                .collect();
            bail!("{}", problems.join("\n\n"));
        }
        pending = waiting
            .into_iter()
            .map(|(path, text, _)| (path, text))
            .collect();
    }
    Ok(built.into_iter().map(BuiltGroup::new).collect())
}

/// The name a group is called by in source: its file name without `std-`, in snake case.
fn call_name(path: &Path) -> String {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    stem.trim_start_matches("std-").replace('-', "_")
}

/// The one group a source file holds, which its name must match.
fn one_group(path: &Path, entries: Vec<GroupEntry>) -> Result<GroupEntry> {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let [entry] = <[GroupEntry; 1]>::try_from(entries).map_err(|found| {
        anyhow::anyhow!(
            "{} holds {} groups; a source file holds one",
            path.display(),
            found.len()
        )
    })?;
    let id = entry.id.split('@').next().unwrap_or(&entry.id);
    if id != stem {
        bail!("{} defines {id}; its name must be {stem}", path.display());
    }
    Ok(entry)
}

use std::collections::BTreeMap;

use anyhow::{Context as _, Result};
use clap::Parser;
use stdlib::build::BuiltGroup;
use stdlib::{files, layout, source, validate};

/// Builds the standard library from its group sources (`groups/**/*.wgn`) into
/// the library's JSON files.
///
/// Only the groups whose file no longer matches its source are written (unless
/// --all), and
/// the refs to them are updated wherever else they are used.
#[derive(Debug, Parser)]
#[command(name = "stdlib")]
struct Cli {
    /// Rebuild every group, not only the ones whose file drifted.
    #[arg(long)]
    all: bool,

    /// Validate the WGSL and report what would change, writing nothing.
    #[arg(long)]
    dry: bool,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let mut built = source::build_all()?;

    let latest: BTreeMap<String, String> = built
        .iter()
        .map(|g| (g.id.clone(), g.reference().to_owned()))
        .collect();
    let mut selected: Vec<String> = Vec::new();
    for group in &built {
        if cli.all || !files::is_current(group)? {
            selected.push(group.id.clone());
        }
    }
    if selected.is_empty() {
        println!("Every library file matches its sources: nothing to build.");
        report(&files::update_refs(&latest, &[], cli.dry)?);
        return Ok(());
    }
    for group in built.iter().filter(|g| selected.contains(&g.id)) {
        println!(
            "{}: {} nodes, {} links",
            group.reference(),
            group.entry.definition.nodes().len(),
            group.entry.definition.edges().len()
        );
    }

    let names: Vec<&str> = selected.iter().map(String::as_str).collect();
    let problems = validate::validate_groups(&built, &names);
    if !problems.is_empty() {
        anyhow::bail!("{}", problems.join("\n\n"));
    }

    layout::layout_headless(&mut built, &names).context("laying out")?;

    let rebuilt: Vec<&BuiltGroup> = built.iter().filter(|g| selected.contains(&g.id)).collect();
    let mut old = Vec::new();
    for group in &rebuilt {
        old.extend(files::current_ref(&group.id)?);
    }
    if !cli.dry {
        for group in &rebuilt {
            files::write_group(group)?;
        }
    }
    report(&files::update_refs(&latest, &old, cli.dry)?);
    Ok(())
}

fn report(rewritten: &files::Rewritten) {
    for (old, new) in &rewritten.renames {
        println!("{old} -> {new}");
    }
    for id in &rewritten.library {
        println!("refs updated in the library file {id}");
    }
    for path in &rewritten.scenes {
        println!("refs updated in {}", path.display());
    }
}

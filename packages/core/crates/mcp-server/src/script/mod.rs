//! `run_script`: a TypeScript script that defines groups and applies commands,
//! run in a sandboxed QuickJS. The groups it defines and the commands it
//! applies become one batch on the open project, applied as one undo step, or
//! only checked with `dry_run`. A script that fails changes nothing.

mod embedded;
mod host;
mod strip;

use std::fmt::Write as _;

use shader_graph::graph::GraphModel;

use crate::view;

/// Runs `source` against `model`. The reply names what the script defined,
/// its warnings and console output, and the batch's change.
pub fn run(model: &mut GraphModel, source: &str, dry_run: bool) -> Result<String, String> {
    let run = host::execute(source);
    let recorded = run.recorded;
    if let Some(error) = run.error {
        let at = error
            .line
            .map_or(String::new(), |line| format!(" at line {line}"));
        let mut text = format!("{}{at}. Nothing was changed.", error.message);
        append_logs(&mut text, &recorded.logs);
        return Err(text);
    }

    let mut out = String::new();
    if recorded.groups.is_empty() {
        out.push_str("the script defined no groups");
    } else {
        let _ = write!(out, "defined {} group(s):", recorded.groups.len());
        for group in &recorded.groups {
            let _ = write!(out, "\n  {} \"{}\"", group.id, group.label);
        }
    }
    for warning in &recorded.warnings {
        let _ = write!(out, "\nwarning {warning}");
    }
    if !recorded.ops.is_empty() {
        let batch = view::apply(model, recorded.ops, dry_run).map_err(|error| {
            let mut text = format!("the script's batch failed: {error}");
            append_logs(&mut text, &recorded.logs);
            text
        })?;
        let _ = write!(out, "\n{batch}");
    } else if dry_run {
        out.push_str("\ndry run: nothing changed");
    }
    append_logs(&mut out, &recorded.logs);
    Ok(out)
}

fn append_logs(text: &mut String, logs: &[String]) {
    if logs.is_empty() {
        return;
    }
    text.push_str("\nconsole:");
    for line in logs {
        let _ = write!(text, "\n  {line}");
    }
}

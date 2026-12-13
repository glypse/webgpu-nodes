//! `run_script`: a TypeScript script that defines groups and applies commands,
//! run in a sandboxed QuickJS. The groups it defines and the commands it
//! applies become one batch on the open project, applied as one undo step, or
//! only checked with `dry_run`. A script that fails changes nothing.

mod embedded;
mod host;
mod strip;

use std::fmt::Write as _;

use serde_json::Value;
use shader_graph::graph::GraphModel;

use crate::view;

/// What a script did before it touches a project: its report, the commands it
/// queued (groups' `importGroups` included), and its console output. Running a
/// script reads no project, so it needs no model.
pub struct Plan {
    report: String,
    ops: Vec<Value>,
    logs: Vec<String>,
}

impl Plan {
    /// The commands the script queued, in order.
    pub fn ops(&self) -> &[Value] {
        &self.ops
    }
}

/// Runs `source` and records what it does.
pub fn plan(source: &str) -> Result<Plan, String> {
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

    let mut report = String::new();
    if recorded.groups.is_empty() {
        report.push_str("the script defined no groups");
    } else {
        let _ = write!(report, "defined {} group(s):", recorded.groups.len());
        for group in &recorded.groups {
            let _ = write!(report, "\n  {} \"{}\"", group.id, group.label);
        }
    }
    for warning in &recorded.warnings {
        let _ = write!(report, "\nwarning {warning}");
    }
    Ok(Plan {
        report,
        ops: recorded.ops,
        logs: recorded.logs,
    })
}

/// Completes a plan's reply. `batch` applies its commands (or checks them, with
/// `dry_run`), and its answer is appended.
pub fn finish(
    plan: Plan,
    dry_run: bool,
    batch: impl FnOnce(Vec<Value>, bool) -> Result<String, String>,
) -> Result<String, String> {
    let Plan {
        mut report,
        ops,
        logs,
    } = plan;
    if !ops.is_empty() {
        let text = batch(ops, dry_run).map_err(|error| {
            let mut text = format!("the script's batch failed: {error}");
            append_logs(&mut text, &logs);
            text
        })?;
        let _ = write!(report, "\n{text}");
    } else if dry_run {
        report.push_str("\ndry run: nothing changed");
    }
    append_logs(&mut report, &logs);
    Ok(report)
}

/// Runs `source` against `model`. The reply names what the script defined,
/// its warnings and console output, and the batch's change.
pub fn run(model: &mut GraphModel, source: &str, dry_run: bool) -> Result<String, String> {
    finish(plan(source)?, dry_run, |ops, dry| {
        view::apply(model, ops, dry)
    })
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

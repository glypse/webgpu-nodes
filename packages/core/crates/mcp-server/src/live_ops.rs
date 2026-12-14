//! The tools' answers while the editor is attached. Each asks the page for what
//! it needs (`LIVE.md`) and formats the answer as the headless session does.
//! Reads that need the core's catalog or graph rules build a throwaway model
//! from the page's project JSON, on the project thread.

use std::collections::BTreeSet;

use rmcp::model::{CallToolResult, ContentBlock};
use serde_json::{Value, json};
use shader_graph::graph::{GraphModel, HistoryCounts};

use crate::live::Live;
use crate::session::{Worker, snapshot_model};
use crate::{script, view};

fn count(value: &Value) -> usize {
    value.as_u64().unwrap_or(0) as usize
}

fn history(value: &Value) -> HistoryCounts {
    HistoryCounts {
        undo: count(&value["undo"]),
        redo: count(&value["redo"]),
    }
}

/// Applies a batch on the page, as one undo step there, and reports the change.
pub async fn apply(live: &Live, commands: Vec<Value>, dry_run: bool) -> Result<String, String> {
    let count = view::parse_batch(commands.clone())?.len();
    let batch = json!({ "kind": "batch", "args": { "ops": commands, "dryRun": dry_run } });
    let answer = live.call("apply", json!({ "command": batch })).await?;
    Ok(view::format_applied(
        &answer["before"],
        &answer["applied"],
        count,
        dry_run,
    ))
}

/// Compiles a text of edit statements against the page's project and applies it there as one batch.
pub async fn graph_edit(
    live: &Live,
    worker: &Worker,
    text: String,
    group: Vec<String>,
    dry_run: bool,
) -> Result<String, String> {
    let project = project_text(live).await?;
    let edit = worker
        .run(move |_| -> Result<group_text::edit::Edit, String> {
            let model = snapshot_model(&project)?;
            group_text::edit::compile(&text, &model, &group)
                .map_err(|errors| view::edit_errors(&errors))
        })
        .await??;
    let applied = apply(live, edit.commands.clone(), dry_run).await?;
    Ok(view::edit_text(&applied, &edit.report, &edit.notes))
}

/// Undo or redo on the page.
pub async fn step(live: &Live, undo: bool) -> Result<String, String> {
    let kind = if undo { "undo" } else { "redo" };
    let answer = live
        .call("apply", json!({ "command": { "kind": kind } }))
        .await?;
    Ok(view::step_text(
        undo,
        answer["moved"].as_bool().unwrap_or(false),
        history(&answer["history"]),
    ))
}

/// The page's diagnostics, as its `diagnostics` query answers them. The page
/// fills in which asset files it has.
pub async fn diagnostics(live: &Live) -> Result<String, String> {
    let answer = live
        .call(
            "read",
            json!({ "query": { "kind": "diagnostics", "args": {} } }),
        )
        .await?;
    serde_json::to_string(&answer).map_err(|e| e.to_string())
}

/// The page's project JSON.
async fn project_text(live: &Live) -> Result<String, String> {
    let answer = live
        .call("read", json!({ "query": { "kind": "getProjectJson" } }))
        .await?;
    answer
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| "The editor sent no project.".to_owned())
}

/// Runs `read` on a model built from the page's project: a copy for this call,
/// on the project thread. `read` may change the copy (a dry run does).
async fn with_model<F>(live: &Live, worker: &Worker, read: F) -> Result<String, String>
where
    F: FnOnce(&mut GraphModel) -> Result<String, String> + Send + 'static,
{
    let text = project_text(live).await?;
    worker
        .run(move |_| -> Result<String, String> {
            let mut model = snapshot_model(&text)?;
            read(&mut model)
        })
        .await?
}

pub async fn catalog_search(
    live: &Live,
    worker: &Worker,
    query: String,
    limit: usize,
) -> Result<String, String> {
    with_model(live, worker, move |model| {
        view::catalog_search(model, &query, limit)
    })
    .await
}

pub async fn graph_read(
    live: &Live,
    worker: &Worker,
    group: Vec<String>,
    offset: usize,
    limit: usize,
    format: view::ReadFormat,
) -> Result<String, String> {
    with_model(live, worker, move |model| {
        view::graph_read(model, &group, offset, limit, format)
    })
    .await
}

/// The project summary: the page's file, history and asset files, with the project's contents.
pub async fn info(live: &Live, worker: &Worker) -> Result<String, String> {
    let answer = live.call("info", json!({})).await?;
    let project = answer["projectJson"]
        .as_str()
        .ok_or_else(|| "The editor sent no project.".to_owned())?
        .to_owned();
    let place = answer["place"].as_str().unwrap_or("unsaved").to_owned();
    let counts = history(&answer["history"]);
    let unsaved = answer["unsavedChanges"].as_bool().unwrap_or(false);
    let files: BTreeSet<String> = answer["filesLoaded"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|file| file.as_str().map(str::to_owned))
        .collect();
    worker
        .run(move |_| -> Result<String, String> {
            let model = snapshot_model(&project)?;
            Ok(view::info_text(
                model.project(),
                &place,
                counts,
                unsaved,
                &|file| files.contains(file),
            ))
        })
        .await?
}

/// Saves the page's project where the editor saves it.
pub async fn save(live: &Live) -> Result<String, String> {
    let answer = live.call("save", json!({})).await?;
    Ok(format!(
        "saved in the editor to {}",
        answer["location"].as_str().unwrap_or("the editor's file")
    ))
}

/// One frame, drawn by the page's player.
pub async fn render(
    live: &Live,
    time: f64,
    width: u32,
    height: u32,
) -> Result<CallToolResult, String> {
    let answer = live
        .call(
            "render",
            json!({ "time": time, "width": width, "height": height }),
        )
        .await?;
    let png = answer["png"]
        .as_str()
        .ok_or_else(|| "The editor sent no image.".to_owned())?;
    Ok(CallToolResult::success(vec![
        ContentBlock::image(png.to_owned(), "image/png"),
        ContentBlock::text(format!(
            "rendered {width}x{height} PNG at {time} s in the editor"
        )),
    ]))
}

/// A script runs here, where it needs no project, and its batch goes to the page.
/// A dry run checks the batch on a copy of the page's project instead.
pub async fn run_script(
    live: &Live,
    worker: &Worker,
    source: String,
    dry_run: bool,
) -> Result<String, String> {
    let plan = worker.run(move |_| script::plan(&source)).await??;
    let ops = plan.ops();
    let batch = if ops.is_empty() {
        Ok(String::new())
    } else if dry_run {
        let ops = ops.to_vec();
        with_model(live, worker, move |model| view::apply(model, ops, true)).await
    } else {
        apply(live, ops.to_vec(), false).await
    };
    script::finish(plan, dry_run, move |_, _| batch)
}

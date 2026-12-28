//! The open project and the GPU, owned by one thread.
//!
//! The core's model is not `Send` (it holds `Rc`s), so it lives on a thread of
//! its own and the tool handlers send it closures. Requests run one at a time,
//! in the order they arrive.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use player_wgpu::Renderer;
use rmcp::model::CallToolResult;
use shader_graph::assets::{self, BundleKind};
use shader_graph::graph::queries::project_json_text;
use shader_graph::graph::{GraphModel, GraphProject, IdSource, load_error_json};

use crate::view;

/// A project as the server holds it: the model, where it came from, and the
/// bytes of its assets' files, by bundle path.
pub struct Loaded {
    pub model: GraphModel,
    pub path: Option<PathBuf>,
    pub format: Format,
    pub files: BTreeMap<String, Vec<u8>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// The project's JSON alone; assets' files sit beside it.
    Json,
    /// A `.wgnodes` zip: `project.json` and the assets' files.
    Bundle,
}

impl Format {
    fn of_path(path: &Path) -> Self {
        if path.extension().is_some_and(|ext| ext == "wgnodes") {
            Self::Bundle
        } else {
            Self::Json
        }
    }
}

const ZIP_MAGIC: &[u8] = b"PK\x03\x04";

/// The open project and the renderer, both used only on the project thread.
#[derive(Default)]
pub struct Session {
    open: Option<Loaded>,
    renderer: Option<Renderer>,
}

impl Session {
    /// The project a read or render means: `document` is a project file to read
    /// for this call only (never saved), else the open project.
    pub fn target(&self, document: Option<&str>) -> Result<TargetRef<'_>, String> {
        match document {
            None => self
                .open
                .as_ref()
                .map(TargetRef::Open)
                .ok_or_else(no_project_message),
            Some(path) => Ok(TargetRef::Read(Box::new(load_file(Path::new(path))?))),
        }
    }

    /// Drops the open project, e.g. when the live editor leaves.
    pub fn close(&mut self) {
        self.open = None;
    }

    pub fn project_open(&mut self, path: &str) -> Result<String, String> {
        let loaded = load_file(Path::new(path))?;
        let summary = view::info(&loaded);
        self.open = Some(loaded);
        Ok(format!("opened {summary}"))
    }

    pub fn project_info(&self) -> Result<String, String> {
        Ok(view::info(
            self.open.as_ref().ok_or_else(no_project_message)?,
        ))
    }

    pub fn project_save(&mut self, path: Option<&str>, overwrite: bool) -> Result<String, String> {
        let loaded = self.open.as_mut().ok_or_else(no_project_message)?;
        let target = match path {
            Some(path) => PathBuf::from(path),
            None => loaded.path.clone().ok_or(
                "The project has no file yet. Pass `path` to save it, e.g. \"my-project.wgnodes\".",
            )?,
        };
        check_overwrite(&target, overwrite)?;
        let format = Format::of_path(&target);
        let json = project_json_text(&loaded.model).map_err(|e| e.to_string())?;
        let project = loaded.model.project();
        let asset_files = project
            .assets
            .iter()
            .map(|asset| {
                loaded
                    .files
                    .get(asset.file())
                    .map(|bytes| (asset.file().to_owned(), bytes.as_slice()))
                    .ok_or_else(|| asset.id().to_owned())
            })
            .collect::<Result<Vec<_>, _>>();

        match format {
            Format::Bundle => {
                let files = asset_files.map_err(|id| missing_file_message(&id))?;
                let bytes = assets::pack_bundle(
                    BundleKind::Project,
                    &json,
                    files.iter().map(|(path, data)| (path.as_str(), *data)),
                )
                .map_err(|e| e.to_string())?;
                write_file(&target, &bytes)?;
            }
            Format::Json => {
                // Only the files the project still uses, and only where none is there yet.
                let folder = target.parent().unwrap_or(Path::new("."));
                write_file(&target, json.as_bytes())?;
                for (path, data) in loaded.files.iter().filter(|(path, _)| {
                    project
                        .assets
                        .iter()
                        .any(|asset| asset.file() == path.as_str())
                }) {
                    let file = folder.join(path);
                    if !file.exists() {
                        write_file_creating(&file, data)?;
                    }
                }
            }
        }
        loaded.model.mark_saved();
        loaded.path = Some(target.clone());
        loaded.format = format;
        Ok(format!("saved {} ({format:?})", target.display()))
    }

    pub fn graph_apply(
        &mut self,
        commands: Vec<serde_json::Value>,
        dry_run: bool,
    ) -> Result<String, String> {
        let loaded = self.open.as_mut().ok_or_else(no_project_message)?;
        view::apply(&mut loaded.model, commands, dry_run)
    }

    /// Compiles a text of edit statements against the document at `group` and applies it as one batch.
    pub fn graph_edit(
        &mut self,
        text: &str,
        group: &[String],
        dry_run: bool,
    ) -> Result<String, String> {
        let loaded = self.open.as_mut().ok_or_else(no_project_message)?;
        let previous = loaded.model.path().to_vec();
        let edit = group_text::edit::compile(text, &loaded.model, group)
            .map_err(|errors| view::edit_errors(&errors))?;
        let mut commands = edit.commands;
        if previous != group {
            commands
                .push(serde_json::json!({ "kind": "jumpToPath", "args": { "path": previous } }));
        }
        let applied = view::apply(&mut loaded.model, commands, dry_run)?;
        Ok(view::edit_text(&applied, &edit.report, &edit.notes))
    }

    pub fn undo(&mut self) -> Result<String, String> {
        step_history(self.open.as_mut().ok_or_else(no_project_message)?, true)
    }

    pub fn redo(&mut self) -> Result<String, String> {
        step_history(self.open.as_mut().ok_or_else(no_project_message)?, false)
    }

    pub fn render(
        &mut self,
        document: Option<&str>,
        time: f64,
        width: u32,
        height: u32,
        live: &[(String, f64)],
    ) -> Result<CallToolResult, String> {
        if !(1..=MAX_RENDER_SIDE).contains(&width) || !(1..=MAX_RENDER_SIDE).contains(&height) {
            return Err(format!(
                "The canvas is {width}x{height}. Width and height must each be from 1 to {MAX_RENDER_SIDE}."
            ));
        }
        if !time.is_finite() || time < 0.0 {
            return Err(format!(
                "The time is {time}. Give a time in seconds, 0 or more."
            ));
        }
        match document {
            None => {
                let loaded = self.open.as_ref().ok_or_else(no_project_message)?;
                crate::render::render(
                    renderer(&mut self.renderer)?,
                    loaded,
                    time,
                    width,
                    height,
                    live,
                )
            }
            // Read for this call only, so it is not held beside the open project.
            Some(path) => {
                let loaded = load_file(Path::new(path))?;
                crate::render::render(
                    renderer(&mut self.renderer)?,
                    &loaded,
                    time,
                    width,
                    height,
                    live,
                )
            }
        }
    }

    pub fn diagnostics(&self, document: Option<&str>) -> Result<String, String> {
        match self.target(document)? {
            TargetRef::Open(loaded) => view::diagnostics(loaded),
            TargetRef::Read(loaded) => view::diagnostics(&loaded),
        }
    }

    pub fn export_component(
        &self,
        out_dir: &Path,
        options: &shader_graph::export::ExportOptions,
        overwrite: bool,
    ) -> Result<String, String> {
        let loaded = self.open.as_ref().ok_or_else(no_project_message)?;
        crate::component::write(loaded, out_dir, options, overwrite)
    }

    pub fn groups_list(&self, path: Option<&str>) -> Result<String, String> {
        match path {
            None => {
                crate::groups::list_open(&self.open.as_ref().ok_or_else(no_project_message)?.model)
            }
            Some(path) => crate::groups::list_bundle(&read_bytes(Path::new(path))?),
        }
    }

    pub fn groups_export(&self, ids: &[String], out: &Path) -> Result<String, String> {
        let loaded = self.open.as_ref().ok_or_else(no_project_message)?;
        crate::groups::export(loaded, ids, out)
    }

    pub fn groups_import(&mut self, path: &str) -> Result<String, String> {
        let bytes = read_bytes(Path::new(path))?;
        let loaded = self.open.as_mut().ok_or_else(no_project_message)?;
        crate::groups::import(loaded, &bytes)
    }

    pub fn catalog_search(&self, query: &str, limit: usize) -> Result<String, String> {
        let loaded = self.open.as_ref().ok_or_else(no_project_message)?;
        view::catalog_search(&loaded.model, query, limit)
    }

    pub fn graph_read(
        &self,
        document: Option<&str>,
        group: &[String],
        offset: usize,
        limit: usize,
        format: view::ReadFormat,
    ) -> Result<String, String> {
        match self.target(document)? {
            TargetRef::Open(loaded) => {
                view::graph_read(&loaded.model, group, offset, limit, format)
            }
            TargetRef::Read(loaded) => {
                view::graph_read(&loaded.model, group, offset, limit, format)
            }
        }
    }
}

/// The project a read targets, borrowed from the session or read for one call.
pub enum TargetRef<'a> {
    Open(&'a Loaded),
    Read(Box<Loaded>),
}

/// Renders in the open project when `document` is absent.
pub const MAX_RENDER_SIDE: u32 = 4096;

fn no_project_message() -> String {
    "No project is open. Call project_open with the path of a .wgnodes bundle or a project JSON file first."
        .to_owned()
}

fn missing_file_message(id: &str) -> String {
    format!(
        "The asset \"{id}\" has no file loaded, so the project can't be saved as a bundle. Open the bundle or the folder that holds its file, or remove the asset."
    )
}

fn step_history(loaded: &mut Loaded, undo: bool) -> Result<String, String> {
    let moved = if undo {
        loaded.model.undo()
    } else {
        loaded.model.redo()
    };
    Ok(view::step_text(undo, moved, loaded.model.history_counts()))
}

/// A model built from a project's JSON, for answers about a project the editor
/// holds. Its ids are random, like a loaded file's.
pub fn snapshot_model(text: &str) -> Result<GraphModel, String> {
    let project = GraphProject::from_json(text).map_err(|e| e.to_string())?;
    Ok(GraphModel::with_ids_replacing_reached(
        project,
        IdSource::Random,
        &[],
    ))
}

/// Reads a project file: a `.wgnodes` bundle (zip) or a project's JSON. Assets
/// of a JSON project are read from the folder beside it, where they are found.
pub fn load_file(path: &Path) -> Result<Loaded, String> {
    let bytes = fs::read(path).map_err(|e| {
        format!(
            "Can't read {}: {e}. Pass the path of an existing .wgnodes bundle or project JSON file.",
            path.display()
        )
    })?;
    if bytes.starts_with(ZIP_MAGIC) {
        let bundle = assets::unpack_bundle(&bytes, BundleKind::Project)
            .map_err(|e| format!("{} isn't a project bundle: {e}", path.display()))?;
        let project = GraphProject::from_json(&bundle.json).map_err(|e| project_error(path, &e))?;
        return Ok(Loaded {
            model: GraphModel::with_ids_replacing_reached(project, IdSource::Random, &[]),
            path: Some(path.to_path_buf()),
            format: Format::Bundle,
            files: bundle.files,
        });
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| {
        format!(
            "{} is neither a .wgnodes bundle nor project JSON (it isn't UTF-8 text).",
            path.display()
        )
    })?;
    let project = GraphProject::from_json(text).map_err(|e| project_error(path, &e))?;
    let folder = path.parent().unwrap_or(Path::new("."));
    let mut files = BTreeMap::new();
    for asset in &project.assets {
        if let Ok(data) = fs::read(folder.join(asset.file())) {
            files.insert(asset.file().to_owned(), data);
        }
    }
    Ok(Loaded {
        model: GraphModel::with_ids_replacing_reached(project, IdSource::Random, &[]),
        path: Some(path.to_path_buf()),
        format: Format::Json,
        files,
    })
}

fn read_bytes(path: &Path) -> Result<Vec<u8>, String> {
    fs::read(path).map_err(|e| {
        format!(
            "Can't read {}: {e}. Pass the path of an existing file.",
            path.display()
        )
    })
}

fn project_error(path: &Path, error: &shader_graph::graph::LoadError) -> String {
    format!(
        "{} isn't a valid project: {error} Details: {}",
        path.display(),
        load_error_json(error)
    )
}

/// Refuses to replace an existing file that isn't a project, unless `overwrite` is set. A prompt
/// steering the agent must not be able to replace any file the user can write.
pub(crate) fn check_overwrite(path: &Path, overwrite: bool) -> Result<(), String> {
    if overwrite || !path.exists() {
        return Ok(());
    }
    let project = match path.extension().and_then(|ext| ext.to_str()) {
        Some("wgnodes" | "wggroups") => true,
        Some("json") => {
            fs::read_to_string(path).is_ok_and(|text| GraphProject::from_json(&text).is_ok())
        }
        _ => false,
    };
    if project {
        Ok(())
    } else {
        Err(format!(
            "{} exists and isn't a project file. Pass `overwrite: true` to replace it.",
            path.display()
        ))
    }
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    fs::write(path, bytes).map_err(|e| format!("Can't write {}: {e}", path.display()))
}

fn write_file_creating(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Can't create {}: {e}", parent.display()))?;
    }
    write_file(path, bytes)
}

fn renderer(slot: &mut Option<Renderer>) -> Result<&mut Renderer, String> {
    if slot.is_none() {
        *slot = Some(Renderer::headless().map_err(|e| {
            format!(
                "The render tool needs a GPU adapter: {e}. Metal, Vulkan or DX12 is used; on a machine without one, install a software Vulkan driver (Mesa lavapipe). Editing and saving work without it."
            )
        })?);
    }
    Ok(slot.as_mut().expect("just made"))
}

/// A job for the project thread. It runs with the session and sends its answer back itself.
type Job = Box<dyn FnOnce(&mut Session) + Send>;

/// The handle the tool handlers use to reach the project thread.
pub struct Worker {
    /// Both are taken when the worker is dropped.
    jobs: Option<mpsc::Sender<Job>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// Waits for the thread to end. It lets go of the GPU as it does, and a process that exits
/// meanwhile unloads the driver it is still calling.
impl Drop for Worker {
    fn drop(&mut self) {
        self.jobs = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Worker {
    pub fn spawn() -> Self {
        let (jobs, received) = mpsc::channel::<Job>();
        let thread = std::thread::Builder::new()
            .name("webgpu-nodes-project".to_owned())
            .spawn(move || {
                let mut session = Session::default();
                for job in received {
                    job(&mut session);
                }
            })
            .expect("the project thread starts");
        Self {
            jobs: Some(jobs),
            thread: Some(thread),
        }
    }

    /// Runs `work` on the project thread. A panic there is reported as an error.
    pub async fn run<T, F>(&self, work: F) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce(&mut Session) -> T + Send + 'static,
    {
        let (reply, answer) = tokio::sync::oneshot::channel();
        let job: Job = Box::new(move |session| {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(session)));
            let _ = reply.send(outcome);
        });
        self.jobs
            .as_ref()
            .and_then(|jobs| jobs.send(job).ok())
            .ok_or("The project thread has stopped.")?;
        match answer.await {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(_)) => Err(
                "The server hit an internal error; the open project may be unchanged. Check the command and try again.".to_owned(),
            ),
            Err(_) => Err("The project thread stopped before answering.".to_owned()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Worker, check_overwrite};
    use std::fs;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn dropping_the_worker_waits_for_its_thread_to_end() {
        let worker = Worker::spawn();
        let ended = Arc::new(AtomicBool::new(false));
        let end = ended.clone();
        let sent = worker.jobs.as_ref().map(|jobs| {
            jobs.send(Box::new(move |_| {
                std::thread::sleep(std::time::Duration::from_millis(50));
                end.store(true, Ordering::SeqCst);
            }))
        });
        assert!(matches!(sent, Some(Ok(()))));
        drop(worker);
        assert!(ended.load(Ordering::SeqCst));
    }

    #[test]
    fn a_file_that_isnt_a_project_is_kept_unless_overwrite_is_set() {
        let dir = std::env::temp_dir().join(format!("wgn-overwrite-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("a folder");
        let notes = dir.join("notes.txt");
        let package = dir.join("package.json");
        let bundle = dir.join("mine.wgnodes");
        fs::write(&notes, "keep").expect("a file");
        fs::write(&package, "{}").expect("a file");
        fs::write(&bundle, "not read here").expect("a file");

        let results = [
            check_overwrite(&notes, false),
            check_overwrite(&package, false),
            check_overwrite(&bundle, false),
            check_overwrite(&dir.join("new.json"), false),
            check_overwrite(&notes, true),
        ];
        fs::remove_dir_all(&dir).expect("cleanup");
        let [text, json, saved, fresh, forced] = results;
        assert!(text.is_err(), "a text file is kept");
        assert!(json.is_err(), "a JSON file that isn't a project is kept");
        assert!(saved.is_ok(), "a bundle is a project");
        assert!(fresh.is_ok(), "a new file needs no option");
        assert!(forced.is_ok(), "the option replaces anything");
    }
}

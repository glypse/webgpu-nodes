//! The MCP tools. Each one forwards to the project thread, or to the attached
//! editor's page when one is connected, and returns its text.

use std::sync::Arc;
use std::time::Duration;

use rmcp::handler::server::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, ServerCapabilities, ServerConfig};
use rmcp::{ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use crate::live::Live;
use crate::live_ops;
use crate::session::Worker;

const OPEN_WHILE_ATTACHED: &str = "The editor is connected, so the server works on the editor's project. Call live_detach first to open a file on disk.";
const SAVE_PATH_WHILE_ATTACHED: &str = "The editor saves its own project: call project_save without `path`, or live_detach first to save a file.";

#[derive(Clone)]
pub struct Server {
    worker: Arc<Worker>,
    live: Arc<Live>,
    tool_router: ToolRouter<Self>,
}

impl Server {
    pub fn new(live: Arc<Live>) -> Self {
        Self {
            worker: Arc::new(Worker::spawn()),
            live,
            tool_router: Self::tool_router(),
        }
    }

    async fn on_session<T, F>(&self, work: F) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce(&mut crate::session::Session) -> Result<T, String> + Send + 'static,
    {
        self.worker.run(work).await?
    }

    /// Starts a call: drops the headless project if the editor left since the
    /// last call, and returns the notices the call's answer must carry.
    async fn begin(&self) -> Option<String> {
        if self.live.take_reset() {
            let _ = self.worker.run(|session| session.close()).await;
        }
        self.live.take_notice()
    }

    fn attached(&self) -> bool {
        self.live.is_attached()
    }

    /// The message for a tool that works on the server's own project, when an
    /// editor is attached instead.
    fn headless_only(&self, tool: &str) -> Option<String> {
        self.attached().then(|| {
            format!("{tool} works on the server's own project, and an editor is connected. Call live_detach first.")
        })
    }
}

/// Puts the call's notices in front of its answer.
fn noticed(notice: Option<String>, result: Result<String, String>) -> Result<String, String> {
    match (notice, result) {
        (None, result) => result,
        (Some(notice), Ok(text)) => Ok(format!("{notice}\n\n{text}")),
        (Some(notice), Err(error)) => Err(format!("{notice}\n\n{error}")),
    }
}

fn noticed_result(
    notice: Option<String>,
    result: Result<CallToolResult, String>,
) -> Result<CallToolResult, String> {
    match (notice, result) {
        (Some(notice), Ok(mut answer)) => {
            answer.content.insert(0, ContentBlock::text(notice));
            Ok(answer)
        }
        (None, result) => result,
        (Some(notice), Err(error)) => Err(format!("{notice}\n\n{error}")),
    }
}

#[derive(Deserialize, JsonSchema)]
pub struct PathArgs {
    /// A .wgnodes bundle, or a project's JSON file.
    pub path: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct SaveArgs {
    /// Where to write. Omit to save over the open file. A .wgnodes path saves a bundle; any other saves JSON.
    pub path: Option<String>,
    /// Replace an existing file that isn't a project (a .wgnodes, .wggroups or JSON project). Off by default.
    pub overwrite: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct SearchArgs {
    /// Words to find in node and group names and aliases.
    pub query: String,
    /// At most this many entries (default 20).
    pub limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ReadArgs {
    /// A project file to read instead of the open project (not saved).
    pub document: Option<String>,
    /// Node ids leading into a group from the root, e.g. ["g1"]. Omit for the root.
    pub group: Option<Vec<String>>,
    /// Index of the first item (nodes, then links) to return (default 0).
    pub offset: Option<usize>,
    /// Items per page (default 200, max 1000). JSON only.
    pub limit: Option<usize>,
    /// "text" (default): the document as group text, for reading and editing. "json": the nodes and links as JSON, paged.
    pub format: Option<crate::view::ReadFormat>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ApplyArgs {
    /// Commands in order, each {"kind": "camelCaseName", "args": {...}}. Applied as one undo step; all or nothing. A command that creates something may name it with "ref": "name", and a later command refers to it as {"ref": "name"} wherever it takes an id.
    pub commands: Vec<Value>,
    /// Check the commands and report the change without keeping it.
    pub dry_run: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct EditArgs {
    /// Statements as group text, applied in order as one batch: `let name = expr` (adds a node, or replaces the node `name` names, by name or handle), `delete name`, `rename name to new`, `name.socket = expr`, a sink call such as `frag_output(color = x)`, and `group id { … }` to replace a group's definition or create a project group.
    pub text: String,
    /// The group to edit, as graph_read takes it: node ids from the root, e.g. ["g1"]. Omit for the root document.
    pub group: Option<Vec<String>>,
    /// Compile and report the change without keeping it.
    pub dry_run: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct RenderArgs {
    /// Time in seconds on the project clock.
    pub time: f64,
    /// Canvas width in pixels (1 to 4096).
    pub width: u32,
    /// Canvas height in pixels (1 to 4096).
    pub height: u32,
    /// A project file to render instead of the open project (not saved).
    pub document: Option<String>,
    /// Live values the host would measure, by name: `cursor.x` and `cursor.y` (the cursor in UV, y up), `cursor.inside`, `cursor.left.down` (also `pressed`, `middle`, `right`), `cursor.wheel.x`, `cursor.wheel.y`. Booleans are 0 or 1. A value left out is its default: the cursor in the centre, everything else 0.
    pub live: Option<std::collections::HashMap<String, f64>>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ExportComponentArgs {
    /// Folder to write into; created if missing. Files there from an earlier export are replaced; any other file that the export would write needs `overwrite`.
    pub out_dir: String,
    /// Replace files in `out_dir` that an earlier export didn't write. Off by default.
    pub overwrite: Option<bool>,
    /// The custom element's tag, such as "my-shader". Its file is <name>.ts and its class is the name in PascalCase.
    pub name: String,
    /// A framework wrapper written beside the element. Omit for the element alone.
    pub framework: Option<shader_graph::export::Framework>,
    /// What a finger on the canvas does when the project reads Touch or the Cursor: "scroll" (default) leaves the page's scrolling alone, and the browser ends the finger when the page starts to scroll; "draw" gives the canvas every move and stops the page scrolling from it.
    pub touch: Option<shader_graph::export::TouchChoice>,
    /// "npm" (default): the element imports the player from its package. "inline" isn't available in this server.
    pub mode: Option<shader_graph::export::ExportMode>,
    /// Renderers the element supports: "webgpu", "webgl2". Default ["webgpu"].
    pub renderers: Option<Vec<shader_graph::export::Renderer>>,
    /// "typescript" (default) or "javascript".
    pub language: Option<shader_graph::export::Language>,
}

#[derive(Deserialize, JsonSchema)]
pub struct GroupsListArgs {
    /// A .wggroups bundle to list instead of the open project's groups.
    pub path: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct GroupsExportArgs {
    /// The ids of the open project's groups to export, as groups_list shows them. Groups they nest come too.
    pub groups: Vec<String>,
    /// Where to write the bundle. Must end in .wggroups.
    pub path: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct GroupsImportArgs {
    /// A .wggroups bundle whose groups come into the open project, as one undo step.
    pub path: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct DocumentArgs {
    /// A project file to check instead of the open project.
    pub document: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct LiveWaitArgs {
    /// How long to wait for the editor, in seconds (default 60, at most 300).
    pub timeout_s: Option<u64>,
}

#[tool_router]
impl Server {
    #[tool(
        name = "project_open",
        description = "Open a .wgnodes bundle or project JSON as the session's project.",
        annotations(read_only_hint = false)
    )]
    async fn project_open(&self, Parameters(args): Parameters<PathArgs>) -> Result<String, String> {
        let notice = self.begin().await;
        let result = if self.attached() {
            Err(OPEN_WHILE_ATTACHED.to_owned())
        } else {
            self.on_session(move |s| s.project_open(&args.path)).await
        };
        noticed(notice, result)
    }

    #[tool(
        name = "project_save",
        description = "Save the open project to its file, or to `path`.",
        annotations(read_only_hint = false)
    )]
    async fn project_save(&self, Parameters(args): Parameters<SaveArgs>) -> Result<String, String> {
        let notice = self.begin().await;
        let overwrite = args.overwrite.unwrap_or(false);
        let result = if self.attached() {
            match args.path {
                Some(_) => Err(SAVE_PATH_WHILE_ATTACHED.to_owned()),
                None => live_ops::save(&self.live).await,
            }
        } else {
            self.on_session(move |s| s.project_save(args.path.as_deref(), overwrite))
                .await
        };
        noticed(notice, result)
    }

    #[tool(
        name = "project_info",
        description = "Summary of the open project: file, settings, documents, groups, assets, history.",
        annotations(read_only_hint = true)
    )]
    async fn project_info(&self) -> Result<String, String> {
        let notice = self.begin().await;
        let result = if self.attached() {
            live_ops::info(&self.live, &self.worker).await
        } else {
            self.on_session(|s| s.project_info()).await
        };
        noticed(notice, result)
    }

    #[tool(
        name = "catalog_search",
        description = "Find nodes and library groups to add, as signatures.",
        annotations(read_only_hint = true)
    )]
    async fn catalog_search(
        &self,
        Parameters(args): Parameters<SearchArgs>,
    ) -> Result<String, String> {
        let notice = self.begin().await;
        let limit = args.limit.unwrap_or(20).clamp(1, 100);
        let result = if self.attached() {
            live_ops::catalog_search(&self.live, &self.worker, args.query, limit).await
        } else {
            self.on_session(move |s| s.catalog_search(&args.query, limit))
                .await
        };
        noticed(notice, result)
    }

    #[tool(
        name = "graph_read",
        description = "A document as group text (default) or as paged JSON nodes and links.",
        annotations(read_only_hint = true)
    )]
    async fn graph_read(&self, Parameters(args): Parameters<ReadArgs>) -> Result<String, String> {
        let notice = self.begin().await;
        let offset = args.offset.unwrap_or(0);
        let limit = args.limit.unwrap_or(200).clamp(1, 1000);
        let group = args.group.unwrap_or_default();
        let format = args.format.unwrap_or_default();
        let result = if self.attached() && args.document.is_none() {
            live_ops::graph_read(&self.live, &self.worker, group, offset, limit, format).await
        } else {
            self.on_session(move |s| {
                s.graph_read(args.document.as_deref(), &group, offset, limit, format)
            })
            .await
        };
        noticed(notice, result)
    }

    #[tool(
        name = "graph_apply",
        description = "Apply edit commands to the open project, in order, as one undo step; all or nothing. Command shapes: see the skill.",
        annotations(read_only_hint = false)
    )]
    async fn graph_apply(&self, Parameters(args): Parameters<ApplyArgs>) -> Result<String, String> {
        let notice = self.begin().await;
        let dry_run = args.dry_run.unwrap_or(false);
        let result = if self.attached() {
            live_ops::apply(&self.live, args.commands, dry_run).await
        } else {
            self.on_session(move |s| s.graph_apply(args.commands, dry_run))
                .await
        };
        noticed(notice, result)
    }

    #[tool(
        name = "graph_edit",
        description = "Apply edit statements, written as group text, to the open project or to a group (by `group`), as one batch: all or nothing. Reports what was added, changed, removed and dropped. Syntax: see the skill.",
        annotations(read_only_hint = false)
    )]
    async fn graph_edit(&self, Parameters(args): Parameters<EditArgs>) -> Result<String, String> {
        let notice = self.begin().await;
        let dry_run = args.dry_run.unwrap_or(false);
        let group = args.group.unwrap_or_default();
        let result = if self.attached() {
            live_ops::graph_edit(&self.live, &self.worker, args.text, group, dry_run).await
        } else {
            self.on_session(move |s| s.graph_edit(&args.text, &group, dry_run))
                .await
        };
        noticed(notice, result)
    }

    #[tool(
        name = "undo",
        description = "Undo the last edit step.",
        annotations(read_only_hint = false)
    )]
    async fn undo(&self) -> Result<String, String> {
        let notice = self.begin().await;
        let result = if self.attached() {
            live_ops::step(&self.live, true).await
        } else {
            self.on_session(|s| s.undo()).await
        };
        noticed(notice, result)
    }

    #[tool(
        name = "redo",
        description = "Redo the last undone edit step.",
        annotations(read_only_hint = false)
    )]
    async fn redo(&self) -> Result<String, String> {
        let notice = self.begin().await;
        let result = if self.attached() {
            live_ops::step(&self.live, false).await
        } else {
            self.on_session(|s| s.redo()).await
        };
        noticed(notice, result)
    }

    #[tool(
        name = "render",
        description = "Draw one frame at a time as a PNG, with wgpu on this machine (or in the attached editor).",
        annotations(read_only_hint = true)
    )]
    async fn render(
        &self,
        Parameters(args): Parameters<RenderArgs>,
    ) -> Result<CallToolResult, String> {
        let notice = self.begin().await;
        let live: Vec<(String, f64)> = args.live.unwrap_or_default().into_iter().collect();
        let result = if self.attached() && args.document.is_none() {
            live_ops::render(&self.live, args.time, args.width, args.height, &live).await
        } else {
            self.on_session(move |s| {
                s.render(
                    args.document.as_deref(),
                    args.time,
                    args.width,
                    args.height,
                    &live,
                )
            })
            .await
        };
        noticed_result(notice, result)
    }

    #[tool(
        name = "diagnostics",
        description = "Every problem the core finds: invalid or mistyped links, zone and type-variable issues, codegen and WGSL errors, per-renderer incompatibilities, images without a file. A JSON list.",
        annotations(read_only_hint = true)
    )]
    async fn diagnostics(
        &self,
        Parameters(args): Parameters<DocumentArgs>,
    ) -> Result<String, String> {
        let notice = self.begin().await;
        let result = if self.attached() && args.document.is_none() {
            live_ops::diagnostics(&self.live).await
        } else {
            self.on_session(move |s| s.diagnostics(args.document.as_deref()))
                .await
        };
        noticed(notice, result)
    }

    #[tool(
        name = "export_component",
        description = "Write the open project as a custom element export (project.bin, the element, an optional framework wrapper, assets, manifest.json) into a folder.",
        annotations(read_only_hint = false)
    )]
    async fn export_component(
        &self,
        Parameters(args): Parameters<ExportComponentArgs>,
    ) -> Result<String, String> {
        let notice = self.begin().await;
        if let Some(message) = self.headless_only("export_component") {
            return noticed(notice, Err(message));
        }
        let overwrite = args.overwrite.unwrap_or(false);
        let options = shader_graph::export::ExportOptions {
            tag: args.name,
            renderers: args
                .renderers
                .unwrap_or_else(|| vec![shader_graph::export::Renderer::Webgpu]),
            language: args
                .language
                .unwrap_or(shader_graph::export::Language::Typescript),
            mode: args.mode.unwrap_or(shader_graph::export::ExportMode::Npm),
            framework: args.framework,
            touch: args.touch,
        };
        let out_dir = std::path::PathBuf::from(args.out_dir);
        let result = self
            .on_session(move |s| s.export_component(&out_dir, &options, overwrite))
            .await;
        noticed(notice, result)
    }

    #[tool(
        name = "groups_list",
        description = "List the open project's groups (ids, labels, node counts, nested groups), or the groups of a .wggroups file when `path` is given.",
        annotations(read_only_hint = true)
    )]
    async fn groups_list(
        &self,
        Parameters(args): Parameters<GroupsListArgs>,
    ) -> Result<String, String> {
        let notice = self.begin().await;
        if args.path.is_none()
            && let Some(message) = self.headless_only("groups_list")
        {
            return noticed(notice, Err(message));
        }
        let result = self
            .on_session(move |s| s.groups_list(args.path.as_deref()))
            .await;
        noticed(notice, result)
    }

    #[tool(
        name = "groups_export",
        description = "Write selected groups of the open project, with the groups they nest and their assets, to a .wggroups bundle.",
        annotations(read_only_hint = false)
    )]
    async fn groups_export(
        &self,
        Parameters(args): Parameters<GroupsExportArgs>,
    ) -> Result<String, String> {
        let notice = self.begin().await;
        if let Some(message) = self.headless_only("groups_export") {
            return noticed(notice, Err(message));
        }
        let out = std::path::PathBuf::from(args.path);
        let result = self
            .on_session(move |s| s.groups_export(&args.groups, &out))
            .await;
        noticed(notice, result)
    }

    #[tool(
        name = "groups_import",
        description = "Import the groups of a .wggroups bundle into the open project, as one undo step. Reports missing dependencies.",
        annotations(read_only_hint = false)
    )]
    async fn groups_import(
        &self,
        Parameters(args): Parameters<GroupsImportArgs>,
    ) -> Result<String, String> {
        let notice = self.begin().await;
        if let Some(message) = self.headless_only("groups_import") {
            return noticed(notice, Err(message));
        }
        let result = self.on_session(move |s| s.groups_import(&args.path)).await;
        noticed(notice, result)
    }

    #[tool(
        name = "live_status",
        description = "The live bridge to the open editor: its port, the pairing code the user enters in the editor, and whether an editor is attached.",
        annotations(read_only_hint = true)
    )]
    async fn live_status(&self) -> Result<String, String> {
        let notice = self.begin().await;
        self.live.ensure_listening().await;
        noticed(notice, Ok(self.live.status()))
    }

    #[tool(
        name = "live_attach_wait",
        description = "Wait, up to timeout_s seconds, for the user to open the editor and enter the pairing code from live_status. While attached, the project tools work on the editor's project.",
        annotations(read_only_hint = true)
    )]
    async fn live_attach_wait(
        &self,
        Parameters(args): Parameters<LiveWaitArgs>,
    ) -> Result<String, String> {
        let notice = self.begin().await;
        self.live.ensure_listening().await;
        let result = if !self.live.is_listening() {
            Err(self.live.status())
        } else {
            let seconds = args.timeout_s.unwrap_or(60).clamp(1, 300);
            if self.live.wait_attached(Duration::from_secs(seconds)).await {
                Ok("The editor is attached. The project tools now work on its project.".to_owned())
            } else {
                Err(format!(
                    "No editor attached after {seconds} s. Ask the user to open the editor and enter the pairing code from live_status, then call live_attach_wait again."
                ))
            }
        };
        noticed(notice, result)
    }

    #[tool(
        name = "live_detach",
        description = "Disconnect the editor. The tools go back to the headless session, which has no project open afterwards.",
        annotations(read_only_hint = false)
    )]
    async fn live_detach(&self) -> Result<String, String> {
        let notice = self.begin().await;
        let text = if self.live.detach() {
            "Detached the editor. The server is headless and has no project open: call project_open to work on a file."
        } else {
            "No editor was attached."
        };
        noticed(notice, Ok(text.to_owned()))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }
}

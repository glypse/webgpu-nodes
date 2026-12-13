//! The MCP tools. Each one forwards to the project thread and returns its text.

use std::sync::Arc;

use rmcp::handler::server::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ServerCapabilities, ServerConfig};
use rmcp::{ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use crate::session::Worker;

#[derive(Clone)]
pub struct Server {
    worker: Arc<Worker>,
    tool_router: ToolRouter<Self>,
}

impl Server {
    pub fn new() -> Self {
        Self {
            worker: Arc::new(Worker::spawn()),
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
    /// "text" (default): one line per node, with its links and non-default inputs, for reading. "json": the nodes and links as JSON, paged.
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
pub struct ScriptArgs {
    /// TypeScript source. It may import only "@webgpu-nodes/groups"; `apply(commands)` queues Command JSON, in order, into the same batch.
    pub source: String,
    /// Run and check the script, and report the change without keeping it.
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
}

#[derive(Deserialize, JsonSchema)]
pub struct ExportComponentArgs {
    /// Folder to write into; created if missing. Files already there are overwritten.
    pub out_dir: String,
    /// The custom element's tag, such as "my-shader". Its file is <name>.ts and its class is the name in PascalCase.
    pub name: String,
    /// A framework wrapper written beside the element. Omit for the element alone.
    pub framework: Option<shader_graph::export::Framework>,
    /// "npm" (default): the element imports the player from its package. "inline" isn't available in this server.
    pub mode: Option<shader_graph::export::ExportMode>,
    /// Renderers the element supports: "webgpu", "webgl2". Default ["webgpu"].
    pub renderers: Option<Vec<shader_graph::export::Renderer>>,
    /// "typescript" (default) or "javascript".
    pub language: Option<shader_graph::export::Language>,
}

#[derive(Deserialize, JsonSchema)]
pub struct GroupsListArgs {
    /// A .groups bundle to list instead of the open project's groups.
    pub path: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct GroupsExportArgs {
    /// The ids of the open project's groups to export, as groups_list shows them. Groups they nest come too.
    pub groups: Vec<String>,
    /// Where to write the bundle. Must end in .groups.
    pub path: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct GroupsImportArgs {
    /// A .groups bundle whose groups come into the open project, as one undo step.
    pub path: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct DocumentArgs {
    /// A project file to check instead of the open project.
    pub document: Option<String>,
}

#[tool_router]
impl Server {
    #[tool(
        name = "project_open",
        description = "Open a .wgnodes bundle or project JSON as the session's project.",
        annotations(read_only_hint = false)
    )]
    async fn project_open(&self, Parameters(args): Parameters<PathArgs>) -> Result<String, String> {
        self.on_session(move |s| s.project_open(&args.path)).await
    }

    #[tool(
        name = "project_save",
        description = "Save the open project to its file, or to `path`.",
        annotations(read_only_hint = false)
    )]
    async fn project_save(&self, Parameters(args): Parameters<SaveArgs>) -> Result<String, String> {
        self.on_session(move |s| s.project_save(args.path.as_deref()))
            .await
    }

    #[tool(
        name = "project_info",
        description = "Summary of the open project: file, settings, documents, groups, assets, history.",
        annotations(read_only_hint = true)
    )]
    async fn project_info(&self) -> Result<String, String> {
        self.on_session(|s| s.project_info()).await
    }

    #[tool(
        name = "catalog_search",
        description = "Find nodes and library groups to add, with their sockets and types.",
        annotations(read_only_hint = true)
    )]
    async fn catalog_search(
        &self,
        Parameters(args): Parameters<SearchArgs>,
    ) -> Result<String, String> {
        let limit = args.limit.unwrap_or(20).clamp(1, 100);
        self.on_session(move |s| s.catalog_search(&args.query, limit))
            .await
    }

    #[tool(
        name = "graph_read",
        description = "A document as a compact text view (default) or as paged JSON nodes and links.",
        annotations(read_only_hint = true)
    )]
    async fn graph_read(&self, Parameters(args): Parameters<ReadArgs>) -> Result<String, String> {
        let offset = args.offset.unwrap_or(0);
        let limit = args.limit.unwrap_or(200).clamp(1, 1000);
        let group = args.group.unwrap_or_default();
        let format = args.format.unwrap_or_default();
        self.on_session(move |s| {
            s.graph_read(args.document.as_deref(), &group, offset, limit, format)
        })
        .await
    }

    #[tool(
        name = "graph_apply",
        description = "Apply edit commands to the open project, in order, as one undo step; all or nothing. Command shapes: see the skill.",
        annotations(read_only_hint = false)
    )]
    async fn graph_apply(&self, Parameters(args): Parameters<ApplyArgs>) -> Result<String, String> {
        let dry_run = args.dry_run.unwrap_or(false);
        self.on_session(move |s| s.graph_apply(args.commands, dry_run))
            .await
    }

    #[tool(
        name = "run_script",
        description = "Run a TypeScript script that defines groups (defineGroup from @webgpu-nodes/groups) and applies commands (apply) to the open project, as one undo step; all or nothing. Shapes: see the skill.",
        annotations(read_only_hint = false)
    )]
    async fn run_script(&self, Parameters(args): Parameters<ScriptArgs>) -> Result<String, String> {
        let dry_run = args.dry_run.unwrap_or(false);
        self.on_session(move |s| s.run_script(&args.source, dry_run))
            .await
    }

    #[tool(
        name = "undo",
        description = "Undo the last edit step.",
        annotations(read_only_hint = false)
    )]
    async fn undo(&self) -> Result<String, String> {
        self.on_session(|s| s.undo()).await
    }

    #[tool(
        name = "redo",
        description = "Redo the last undone edit step.",
        annotations(read_only_hint = false)
    )]
    async fn redo(&self) -> Result<String, String> {
        self.on_session(|s| s.redo()).await
    }

    #[tool(
        name = "render",
        description = "Draw one frame at a time as a PNG, with wgpu on this machine.",
        annotations(read_only_hint = true)
    )]
    async fn render(
        &self,
        Parameters(args): Parameters<RenderArgs>,
    ) -> Result<CallToolResult, String> {
        self.on_session(move |s| {
            s.render(args.document.as_deref(), args.time, args.width, args.height)
        })
        .await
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
        self.on_session(move |s| s.diagnostics(args.document.as_deref()))
            .await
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
        };
        let out_dir = std::path::PathBuf::from(args.out_dir);
        self.on_session(move |s| s.export_component(&out_dir, &options))
            .await
    }

    #[tool(
        name = "groups_list",
        description = "List the open project's groups (ids, labels, node counts, nested groups), or the groups of a .groups file when `path` is given.",
        annotations(read_only_hint = true)
    )]
    async fn groups_list(
        &self,
        Parameters(args): Parameters<GroupsListArgs>,
    ) -> Result<String, String> {
        self.on_session(move |s| s.groups_list(args.path.as_deref()))
            .await
    }

    #[tool(
        name = "groups_export",
        description = "Write selected groups of the open project, with the groups they nest and their assets, to a .groups bundle.",
        annotations(read_only_hint = false)
    )]
    async fn groups_export(
        &self,
        Parameters(args): Parameters<GroupsExportArgs>,
    ) -> Result<String, String> {
        let out = std::path::PathBuf::from(args.path);
        self.on_session(move |s| s.groups_export(&args.groups, &out))
            .await
    }

    #[tool(
        name = "groups_import",
        description = "Import the groups of a .groups bundle into the open project, as one undo step. Reports missing dependencies.",
        annotations(read_only_hint = false)
    )]
    async fn groups_import(
        &self,
        Parameters(args): Parameters<GroupsImportArgs>,
    ) -> Result<String, String> {
        self.on_session(move |s| s.groups_import(&args.path)).await
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }
}

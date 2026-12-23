//! The language server's loop. Edits are analysed after a short quiet period, and a
//! request first analyses its document's latest text, so an answer never comes from
//! an older edit. A panic in the analysis is caught: the file keeps its last good
//! analysis and the server goes on.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::error::Error;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crossbeam_channel::RecvTimeoutError;
use group_text::analysis::position::LineIndex;
use group_text::analysis::{Analysis, Severity};
use group_text::ast::Pos;
use group_text::complete::{Kind, complete};
use group_text::workspace::{Location as CoreLocation, Workspace};
use lsp_server::{Connection, ErrorCode, Message, Notification, Request, RequestId, Response};
use lsp_types::notification::{
    DidChangeTextDocument, DidCloseTextDocument, DidOpenTextDocument, Notification as _,
    PublishDiagnostics,
};
use lsp_types::request::{
    CodeActionRequest, Completion, DocumentSymbolRequest, GotoDefinition, HoverRequest,
    PrepareRenameRequest, References, Rename, Request as _, SemanticTokensFullRequest,
};
use lsp_types::{
    CodeAction, CodeActionKind, CodeActionOrCommand, CodeActionParams,
    CodeActionProviderCapability, CodeActionResponse, CompletionItem, CompletionItemKind,
    CompletionOptions, CompletionParams, CompletionResponse, Diagnostic,
    DidChangeTextDocumentParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams,
    DocumentSymbolParams, DocumentSymbolResponse, GotoDefinitionParams, GotoDefinitionResponse,
    Hover, HoverContents, HoverParams, HoverProviderCapability, InitializeParams, InitializeResult,
    Location, MarkedString, OneOf, PrepareRenameResponse, PublishDiagnosticsParams,
    ReferenceParams, RenameOptions, RenameParams, SemanticTokenType, SemanticTokens,
    SemanticTokensFullOptions, SemanticTokensLegend, SemanticTokensOptions, SemanticTokensParams,
    SemanticTokensResult, SemanticTokensServerCapabilities, ServerCapabilities,
    TextDocumentPositionParams, TextDocumentSyncCapability, TextDocumentSyncKind, TextEdit, Uri,
    WorkspaceEdit, WorkspaceFolder,
};
use serde::de::DeserializeOwned;
use shader_graph::graph::{GraphModel, GraphProject, IdSource};

use crate::convert::{self, TOKEN_TYPES};

/// How long an edit waits for the next one before it is analysed.
pub const DEBOUNCE: Duration = Duration::from_millis(150);

pub fn run(connection: Connection) -> Result<(), Box<dyn Error + Sync + Send>> {
    let (id, params) = connection.initialize_start()?;
    let params: InitializeParams = serde_json::from_value(params)?;
    let result = InitializeResult {
        capabilities: capabilities(),
        server_info: Some(lsp_types::ServerInfo {
            name: "wgn-lsp".to_owned(),
            version: Some(env!("CARGO_PKG_VERSION").to_owned()),
        }),
    };
    connection.initialize_finish(id, serde_json::to_value(result)?)?;

    let mut server = Server {
        connection,
        workspace: Workspace::new(),
        model: GraphModel::with_ids(GraphProject::default(), IdSource::sequential()),
        buffers: BTreeMap::new(),
        dirty: HashMap::new(),
    };
    server.load_folders(&folders_of(&params));
    server.main_loop()
}

fn capabilities() -> ServerCapabilities {
    ServerCapabilities {
        text_document_sync: Some(TextDocumentSyncCapability::Kind(TextDocumentSyncKind::FULL)),
        hover_provider: Some(HoverProviderCapability::Simple(true)),
        definition_provider: Some(OneOf::Left(true)),
        references_provider: Some(OneOf::Left(true)),
        rename_provider: Some(OneOf::Right(RenameOptions {
            prepare_provider: Some(true),
            work_done_progress_options: Default::default(),
        })),
        document_symbol_provider: Some(OneOf::Left(true)),
        code_action_provider: Some(CodeActionProviderCapability::Simple(true)),
        completion_provider: Some(CompletionOptions {
            resolve_provider: Some(false),
            ..Default::default()
        }),
        semantic_tokens_provider: Some(SemanticTokensServerCapabilities::SemanticTokensOptions(
            SemanticTokensOptions {
                legend: SemanticTokensLegend {
                    token_types: TOKEN_TYPES
                        .iter()
                        .map(|name| SemanticTokenType::new(name))
                        .collect(),
                    token_modifiers: vec![lsp_types::SemanticTokenModifier::new("declaration")],
                },
                full: Some(SemanticTokensFullOptions::Bool(true)),
                range: Some(false),
                ..Default::default()
            },
        )),
        ..Default::default()
    }
}

/// The workspace folders, or the root the client gave when it gave none.
#[allow(deprecated)]
fn folders_of(params: &InitializeParams) -> Vec<PathBuf> {
    let folders: Vec<WorkspaceFolder> = params.workspace_folders.clone().unwrap_or_default();
    let roots: Vec<PathBuf> = folders
        .iter()
        .filter_map(|folder| path_of(&folder.uri))
        .collect();
    if roots.is_empty() {
        return params
            .root_uri
            .as_ref()
            .and_then(path_of)
            .into_iter()
            .collect();
    }
    roots
}

/// The file path of a `file:` URI, percent-decoded. Other schemes have none.
pub fn path_of(uri: &Uri) -> Option<PathBuf> {
    let text = uri.as_str().strip_prefix("file://")?;
    let path = percent_decode(text);
    Some(PathBuf::from(strip_slash_before_drive(&path)))
}

pub fn uri_of(path: &Path) -> Option<Uri> {
    // Windows paths use backslashes, which a URI doesn't.
    let text = path.to_string_lossy();
    let text = if cfg!(windows) {
        text.replace('\\', "/")
    } else {
        text.into_owned()
    };
    file_uri(&text).parse().ok()
}

/// The URI text of a path with `/` separators. A drive's colon stays literal, as Zed writes it.
fn file_uri(path: &str) -> String {
    if has_drive(path) {
        format!("file:///{}:{}", &path[..1], percent_encode(&path[2..]))
    } else {
        format!("file://{}", percent_encode(path))
    }
}

fn has_drive(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

/// A URI's path has a slash before a drive letter (`/C:/x`), which the path doesn't.
fn strip_slash_before_drive(path: &str) -> &str {
    match path.strip_prefix('/') {
        Some(rest) if has_drive(rest) => rest,
        _ => path,
    }
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(digits) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(byte) = u8::from_str_radix(digits, 16)
        {
            out.push(byte);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn percent_encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

struct Server {
    connection: Connection,
    workspace: Workspace,
    /// Analyses complete against the registry: a project's groups are not known here.
    model: GraphModel,
    /// The text of each open document. The workspace holds the text it last analysed.
    buffers: BTreeMap<String, String>,
    /// Open documents with an edit not yet analysed, and when to analyse it.
    dirty: HashMap<String, Instant>,
}

type Failure = Box<dyn Error + Sync + Send>;

impl Server {
    fn main_loop(&mut self) -> Result<(), Failure> {
        loop {
            let next = self.dirty.values().min().copied();
            let message = match next {
                Some(at) => match self
                    .connection
                    .receiver
                    .recv_timeout(at.saturating_duration_since(Instant::now()))
                {
                    Ok(message) => Some(message),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return Ok(()),
                },
                None => match self.connection.receiver.recv() {
                    Ok(message) => Some(message),
                    Err(_) => return Ok(()),
                },
            };
            if let Some(message) = message {
                match message {
                    Message::Request(request) => {
                        if self.connection.handle_shutdown(&request)? {
                            return Ok(());
                        }
                        self.request(request)?;
                    }
                    Message::Notification(notification) => self.notification(notification)?,
                    Message::Response(_) => {}
                }
            }
            self.analyse_due()?;
        }
    }

    /// Scans the folders for `.wgn` files, as the workspace's files on disk.
    fn load_folders(&mut self, folders: &[PathBuf]) {
        let mut paths = Vec::new();
        let mut visited = HashSet::new();
        for folder in folders {
            collect_wgn(folder, &mut visited, &mut paths);
        }
        paths.sort();
        let files = paths.iter().filter_map(|path| {
            Some((
                uri_of(path)?.as_str().to_owned(),
                fs::read_to_string(path).ok()?,
            ))
        });
        self.workspace.load(files);
    }

    fn notification(&mut self, notification: Notification) -> Result<(), Failure> {
        match notification.method.as_str() {
            DidOpenTextDocument::METHOD => {
                let params: DidOpenTextDocumentParams = cast(notification.params)?;
                let uri = params.text_document.uri.as_str().to_owned();
                self.buffers
                    .insert(uri.clone(), params.text_document.text.clone());
                self.dirty.remove(&uri);
                self.analyse_and_publish(&uri)?;
            }
            DidChangeTextDocument::METHOD => {
                let params: DidChangeTextDocumentParams = cast(notification.params)?;
                let uri = params.text_document.uri.as_str().to_owned();
                // Full sync: the last change holds the whole text.
                if let Some(change) = params.content_changes.into_iter().last() {
                    self.buffers.insert(uri.clone(), change.text);
                    self.dirty.insert(uri, Instant::now() + DEBOUNCE);
                }
            }
            DidCloseTextDocument::METHOD => {
                let params: DidCloseTextDocumentParams = cast(notification.params)?;
                let uri = params.text_document.uri.as_str().to_owned();
                self.buffers.remove(&uri);
                self.dirty.remove(&uri);
                // The file is back to its text on disk, if it has any.
                let disk =
                    path_of(&params.text_document.uri).and_then(|p| fs::read_to_string(p).ok());
                match disk {
                    Some(text) => {
                        self.workspace.set(&uri, &text);
                    }
                    None => {
                        self.workspace.remove(&uri);
                    }
                }
                self.publish(&uri, Vec::new())?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Analyses the documents whose quiet period has passed.
    fn analyse_due(&mut self) -> Result<(), Failure> {
        let now = Instant::now();
        let due: Vec<String> = self
            .dirty
            .iter()
            .filter(|(_, at)| **at <= now)
            .map(|(uri, _)| uri.clone())
            .collect();
        for uri in due {
            self.dirty.remove(&uri);
            self.analyse_and_publish(&uri)?;
        }
        Ok(())
    }

    /// Analyses an open document's buffer now, if it has an edit waiting.
    fn fresh(&mut self, uri: &str) -> Result<(), Failure> {
        if self.dirty.remove(uri).is_some() {
            self.analyse_and_publish(uri)?;
        }
        Ok(())
    }

    fn analyse_and_publish(&mut self, uri: &str) -> Result<(), Failure> {
        let Some(text) = self.buffers.get(uri).cloned() else {
            return Ok(());
        };
        let changed = self.workspace.set(uri, &text);
        for path in changed {
            if self.buffers.contains_key(&path) {
                let diagnostics = self.diagnostics_of(&path);
                self.publish(&path, diagnostics)?;
            }
        }
        Ok(())
    }

    fn diagnostics_of(&self, uri: &str) -> Vec<Diagnostic> {
        let Some(analysis) = self.workspace.analysis(uri) else {
            return Vec::new();
        };
        let index = LineIndex::new(analysis.text());
        analysis
            .diagnostics()
            .iter()
            .map(|d| convert::to_diagnostic(&index, d))
            .collect()
    }

    fn publish(&mut self, uri: &str, diagnostics: Vec<Diagnostic>) -> Result<(), Failure> {
        let Some(parsed) = uri.parse::<Uri>().ok() else {
            return Ok(());
        };
        let params = PublishDiagnosticsParams {
            uri: parsed,
            diagnostics,
            version: None,
        };
        self.send_notification(PublishDiagnostics::METHOD, params)
    }

    fn send_notification<P: serde::Serialize>(
        &self,
        method: &str,
        params: P,
    ) -> Result<(), Failure> {
        self.connection
            .sender
            .send(Message::Notification(Notification::new(
                method.to_owned(),
                params,
            )))?;
        Ok(())
    }

    fn request(&mut self, request: Request) -> Result<(), Failure> {
        let id = request.id.clone();
        let outcome = catch_unwind(AssertUnwindSafe(|| self.answer(request)));
        let response = match outcome {
            Ok(Ok(response)) => response,
            Ok(Err(error)) => return Err(error),
            Err(_) => Response::new_err(
                id,
                ErrorCode::InternalError as i32,
                "the analysis of this request failed".to_owned(),
            ),
        };
        self.connection.sender.send(Message::Response(response))?;
        Ok(())
    }

    /// The response to a request. Requests on a document first analyse its latest text.
    fn answer(&mut self, request: Request) -> Result<Response, Failure> {
        let id: RequestId = request.id.clone();
        match request.method.as_str() {
            HoverRequest::METHOD => {
                let params: HoverParams = cast(request.params)?;
                let position = params.text_document_position_params;
                let uri = position.text_document.uri.as_str().to_owned();
                self.fresh(&uri)?;
                let answer = self.hover(&position);
                Ok(Response::new_ok(id, answer))
            }
            GotoDefinition::METHOD => {
                let params: GotoDefinitionParams = cast(request.params)?;
                let position = params.text_document_position_params;
                self.fresh(position.text_document.uri.as_str())?;
                let found = self.locations(&position, |w, path, pos| {
                    w.definition(path, pos).into_iter().collect()
                });
                let answer = found.map(|locations| match locations.as_slice() {
                    [only] => GotoDefinitionResponse::Scalar(only.clone()),
                    _ => GotoDefinitionResponse::Array(locations),
                });
                Ok(Response::new_ok(id, answer))
            }
            References::METHOD => {
                let params: ReferenceParams = cast(request.params)?;
                let include = params.context.include_declaration;
                let position = params.text_document_position;
                self.fresh(position.text_document.uri.as_str())?;
                let answer =
                    self.locations(&position, |w, path, pos| w.references(path, pos, include));
                Ok(Response::new_ok(id, answer))
            }
            PrepareRenameRequest::METHOD => {
                let params: TextDocumentPositionParams = cast(request.params)?;
                let uri = params.text_document.uri.as_str().to_owned();
                self.fresh(&uri)?;
                let answer = self.prepare_rename(&params);
                Ok(Response::new_ok(id, answer))
            }
            Rename::METHOD => {
                let params: RenameParams = cast(request.params)?;
                let position = params.text_document_position;
                let uri = position.text_document.uri.as_str().to_owned();
                self.fresh(&uri)?;
                Ok(match self.rename(&position, &params.new_name) {
                    Ok(edit) => Response::new_ok(id, edit),
                    Err(message) => Response::new_err(id, ErrorCode::InvalidParams as i32, message),
                })
            }
            DocumentSymbolRequest::METHOD => {
                let params: DocumentSymbolParams = cast(request.params)?;
                let uri = params.text_document.uri.as_str().to_owned();
                self.fresh(&uri)?;
                let answer = self.workspace.analysis(&uri).map(|analysis| {
                    let index = LineIndex::new(analysis.text());
                    DocumentSymbolResponse::Nested(convert::to_symbols(&index, &analysis.outline()))
                });
                Ok(Response::new_ok(id, answer))
            }
            SemanticTokensFullRequest::METHOD => {
                let params: SemanticTokensParams = cast(request.params)?;
                let uri = params.text_document.uri.as_str().to_owned();
                self.fresh(&uri)?;
                let answer = self.workspace.analysis(&uri).map(|analysis| {
                    let index = LineIndex::new(analysis.text());
                    SemanticTokensResult::Tokens(SemanticTokens {
                        result_id: None,
                        data: convert::encode_tokens(&index, analysis.tokens()),
                    })
                });
                Ok(Response::new_ok(id, answer))
            }
            Completion::METHOD => {
                let params: CompletionParams = cast(request.params)?;
                let position = params.text_document_position;
                let uri = position.text_document.uri.as_str().to_owned();
                self.fresh(&uri)?;
                let answer = self.completions(&position);
                Ok(Response::new_ok(id, answer))
            }
            CodeActionRequest::METHOD => {
                let params: CodeActionParams = cast(request.params)?;
                let uri = params.text_document.uri.as_str().to_owned();
                self.fresh(&uri)?;
                let answer = self.code_actions(&uri, params.range);
                Ok(Response::new_ok(id, answer))
            }
            _ => Ok(Response::new_err(
                id,
                ErrorCode::MethodNotFound as i32,
                format!("the server doesn't handle {}", request.method),
            )),
        }
    }

    fn hover(&self, position: &TextDocumentPositionParams) -> Option<Hover> {
        let uri = position.text_document.uri.as_str();
        let analysis = self.workspace.analysis(uri)?;
        let index = LineIndex::new(analysis.text());
        let pos = convert::from_position(&index, position.position);
        let found = self.workspace.hover(uri, pos)?;
        Some(Hover {
            contents: HoverContents::Scalar(MarkedString::from_language_code(
                "wgn".to_owned(),
                found.text,
            )),
            range: Some(convert::to_range(&index, found.span)),
        })
    }

    /// The core's locations as LSP's, for the position's document.
    fn locations(
        &self,
        position: &TextDocumentPositionParams,
        find: impl Fn(&Workspace, &str, Pos) -> Vec<CoreLocation>,
    ) -> Option<Vec<Location>> {
        let uri = position.text_document.uri.as_str();
        let analysis = self.workspace.analysis(uri)?;
        let index = LineIndex::new(analysis.text());
        let pos = convert::from_position(&index, position.position);
        let found = find(&self.workspace, uri, pos);
        Some(
            found
                .into_iter()
                .filter_map(|location| {
                    let target = self.workspace.analysis(&location.path)?;
                    let target_index = LineIndex::new(target.text());
                    Some(Location {
                        uri: location.path.parse().ok()?,
                        range: convert::to_range(&target_index, location.span),
                    })
                })
                .collect(),
        )
    }

    fn prepare_rename(
        &self,
        position: &TextDocumentPositionParams,
    ) -> Option<PrepareRenameResponse> {
        let uri = position.text_document.uri.as_str();
        let analysis = self.workspace.analysis(uri)?;
        let index = LineIndex::new(analysis.text());
        let pos = convert::from_position(&index, position.position);
        let span = self.workspace.prepare_rename(uri, pos).ok()?;
        Some(PrepareRenameResponse::Range(convert::to_range(
            &index, span,
        )))
    }

    // `WorkspaceEdit` is keyed by `Uri`, which the protocol fixes; its interior mutability is never touched here.
    #[allow(clippy::mutable_key_type)]
    fn rename(
        &self,
        position: &TextDocumentPositionParams,
        new_name: &str,
    ) -> Result<WorkspaceEdit, String> {
        let uri = position.text_document.uri.as_str();
        let Some(analysis) = self.workspace.analysis(uri) else {
            return Err("the document isn't in the workspace".to_owned());
        };
        let index = LineIndex::new(analysis.text());
        let pos = convert::from_position(&index, position.position);
        let edits = self
            .workspace
            .rename(uri, pos, new_name)
            .map_err(|e| e.to_string())?;
        let mut changes = HashMap::new();
        for (path, file_edits) in edits {
            let Some(target) = self.workspace.analysis(&path) else {
                continue;
            };
            let target_index = LineIndex::new(target.text());
            let Some(parsed) = path.parse::<Uri>().ok() else {
                continue;
            };
            let converted: Vec<TextEdit> = file_edits
                .iter()
                .map(|edit| TextEdit {
                    range: lsp_types::Range {
                        start: convert::to_position(&target_index, edit.start),
                        end: convert::to_position(&target_index, edit.end),
                    },
                    new_text: edit.text.clone(),
                })
                .collect();
            changes.insert(parsed, converted);
        }
        Ok(WorkspaceEdit {
            changes: Some(changes),
            ..Default::default()
        })
    }

    fn completions(&self, position: &TextDocumentPositionParams) -> Option<CompletionResponse> {
        let analysis = self
            .workspace
            .analysis(position.text_document.uri.as_str())?;
        let index = LineIndex::new(analysis.text());
        let offset = index.offset(convert::from_position(&index, position.position));
        let items = complete(analysis.text(), offset, &self.model, &[]);
        let mut out: Vec<CompletionItem> = items
            .into_iter()
            .map(|item| CompletionItem {
                label: item.label,
                kind: Some(match item.kind {
                    Kind::Node => CompletionItemKind::FUNCTION,
                    Kind::Group => CompletionItemKind::CLASS,
                    Kind::Socket => CompletionItemKind::PROPERTY,
                    Kind::Variant => CompletionItemKind::ENUM_MEMBER,
                    Kind::Name => CompletionItemKind::VARIABLE,
                }),
                detail: item.detail,
                ..Default::default()
            })
            .collect();
        // Groups of the other files: callable wherever a node is.
        if out
            .iter()
            .any(|item| item.kind == Some(CompletionItemKind::FUNCTION))
        {
            let known: Vec<String> = out.iter().map(|item| item.label.clone()).collect();
            for (path, label) in self.workspace_group_labels() {
                if known.contains(&label) {
                    continue;
                }
                out.push(CompletionItem {
                    label,
                    kind: Some(CompletionItemKind::CLASS),
                    detail: Some(format!("group in {path}")),
                    ..Default::default()
                });
            }
        }
        Some(CompletionResponse::Array(out))
    }

    /// The snake-case call name of each group in the workspace, with its file.
    fn workspace_group_labels(&self) -> Vec<(String, String)> {
        let mut labels = Vec::new();
        for (path, id) in self.workspace.groups() {
            labels.push((path, id.replace('-', "_")));
        }
        labels
    }

    // `WorkspaceEdit` is keyed by `Uri`, which the protocol fixes; its interior mutability is never touched here.
    #[allow(clippy::mutable_key_type)]
    fn code_actions(&self, uri: &str, range: lsp_types::Range) -> Option<CodeActionResponse> {
        let analysis: &Analysis = self.workspace.analysis(uri)?;
        let index = LineIndex::new(analysis.text());
        let parsed = uri.parse::<Uri>().ok()?;
        let mut actions = Vec::new();
        for diagnostic in analysis.diagnostics() {
            let Some(fix) = &diagnostic.fix else {
                continue;
            };
            let lsp_range = convert::to_range(&index, diagnostic.span);
            if !overlaps(lsp_range, range) || diagnostic.severity != Severity::Hint {
                continue;
            }
            let edit = TextEdit {
                range: lsp_types::Range {
                    start: convert::to_position(&index, fix.start),
                    end: convert::to_position(&index, fix.end),
                },
                new_text: fix.text.clone(),
            };
            let mut changes = HashMap::new();
            changes.insert(parsed.clone(), vec![edit]);
            actions.push(CodeActionOrCommand::CodeAction(CodeAction {
                title: format!("Use the editor's form: {}", diagnostic.message),
                kind: Some(CodeActionKind::QUICKFIX),
                diagnostics: Some(vec![convert::to_diagnostic(&index, diagnostic)]),
                edit: Some(WorkspaceEdit {
                    changes: Some(changes),
                    ..Default::default()
                }),
                is_preferred: Some(true),
                ..Default::default()
            }));
        }
        Some(actions)
    }
}

fn overlaps(a: lsp_types::Range, b: lsp_types::Range) -> bool {
    a.start <= b.end && b.start <= a.end
}

fn cast<T: DeserializeOwned>(value: serde_json::Value) -> Result<T, Failure> {
    Ok(serde_json::from_value(value)?)
}

/// The `.wgn` files under `dir`, skipping hidden directories and build output. Links are
/// followed, since shared group folders are often linked in. `visited` holds the canonical path of
/// each folder and file already taken, so a link back up the tree ends there and a folder linked
/// twice is read once.
fn collect_wgn(dir: &Path, visited: &mut HashSet<PathBuf>, out: &mut Vec<PathBuf>) {
    let Ok(canonical) = fs::canonicalize(dir) else {
        return;
    };
    if !visited.insert(canonical) {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if path.is_dir() {
            if !name.starts_with('.')
                && !matches!(name.as_ref(), "node_modules" | "target" | "dist")
            {
                collect_wgn(&path, visited, out);
            }
        } else if path.extension().is_some_and(|e| e == "wgn")
            && fs::canonicalize(&path).is_ok_and(|file| visited.insert(file))
        {
            out.push(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uri(text: &str) -> Uri {
        text.parse().expect("a valid URI")
    }

    #[test]
    fn a_drive_letter_uri_gives_a_drive_path() {
        assert_eq!(
            path_of(&uri("file:///C:/Users/me/luma.wgn")),
            Some(PathBuf::from("C:/Users/me/luma.wgn"))
        );
        assert_eq!(
            path_of(&uri("file:///c%3A/Users/me/a%20b.wgn")),
            Some(PathBuf::from("c:/Users/me/a b.wgn"))
        );
    }

    #[test]
    fn a_posix_uri_keeps_its_leading_slash() {
        assert_eq!(
            path_of(&uri("file:///tmp/a%20b.wgn")),
            Some(PathBuf::from("/tmp/a b.wgn"))
        );
    }

    #[test]
    fn a_drive_path_becomes_a_uri_with_a_slash_before_the_drive() {
        assert_eq!(
            file_uri("C:/Users/me/a b.wgn"),
            "file:///C:/Users/me/a%20b.wgn"
        );
    }

    #[test]
    fn a_posix_path_becomes_a_file_uri() {
        assert_eq!(file_uri("/tmp/a b.wgn"), "file:///tmp/a%20b.wgn");
    }

    #[test]
    fn a_path_survives_the_round_trip_through_a_uri() {
        let path = PathBuf::from("C:/Users/me/a b.wgn");
        let parsed = uri_of(&path).expect("a URI");
        assert_eq!(path_of(&parsed), Some(path));
    }

    #[cfg(unix)]
    #[test]
    fn links_are_followed_once_and_a_loop_ends() {
        let root: PathBuf = std::env::temp_dir().join(format!("wgn-scan-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("sub")).expect("a folder");
        fs::create_dir_all(root.join("lib")).expect("a folder");
        fs::write(root.join("a.wgn"), "").expect("a file");
        fs::write(root.join("sub/b.wgn"), "").expect("a file");
        fs::write(root.join("lib/c.wgn"), "").expect("a file");
        std::os::unix::fs::symlink(&root, root.join("sub/up")).expect("a link");
        std::os::unix::fs::symlink(root.join("lib"), root.join("shared")).expect("a link");

        let mut found = Vec::new();
        collect_wgn(&root, &mut HashSet::new(), &mut found);
        fs::remove_dir_all(&root).expect("cleanup");
        found.sort();
        let names: Vec<String> = found
            .iter()
            .map(|p| p.strip_prefix(&root).unwrap_or(p).display().to_string())
            .collect();
        assert_eq!(found.len(), 3, "{names:?}");
        assert!(names.contains(&"a.wgn".to_owned()), "{names:?}");
        assert!(names.contains(&"sub/b.wgn".to_owned()), "{names:?}");
        assert!(names.iter().any(|n| n.ends_with("c.wgn")), "{names:?}");
    }
}

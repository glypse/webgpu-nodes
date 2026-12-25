//! The live bridge over a real socket. A mock page (a WebSocket client with a
//! real `GraphModel`, on its own thread) pairs with the server, and the project
//! tools route to it instead of the headless session.

use std::net::TcpListener as StdListener;
use std::path::PathBuf;
use std::thread::{self, JoinHandle};

use futures_util::{SinkExt, StreamExt};
use rmcp::model::CallToolRequestParams;
use rmcp::transport::TokioChildProcess;
use rmcp::{RoleClient, ServiceExt, service::RunningService};
use serde_json::{Value, json};
use shader_graph::graph::queries::{Query, project_json_text};
use shader_graph::graph::{Command, GraphModel, GraphProject, IdSource};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

type Client = RunningService<RoleClient, ()>;

const ALLOWED_ORIGIN: &str = "http://localhost:5173";

/// A port nothing is listening on, for the server to bind.
fn free_port() -> u16 {
    StdListener::bind("127.0.0.1:0")
        .expect("a free port")
        .local_addr()
        .expect("an address")
        .port()
}

/// Starts the server with its live bridge on `port`, as an MCP client does over stdio.
async fn connect(port: u16) -> Client {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_webgpu-nodes-mcp"));
    command.arg("--live-port").arg(port.to_string());
    let transport = TokioChildProcess::new(command).expect("the server starts");
    ().serve(transport).await.expect("the client connects")
}

/// The result as JSON: `{ "isError": bool, "content": [...] }`.
async fn call(client: &Client, name: &str, arguments: Value) -> Value {
    let map = arguments.as_object().cloned().unwrap_or_default();
    let result = client
        .call_tool(CallToolRequestParams::new(name.to_owned()).with_arguments(map))
        .await
        .expect("the call is answered");
    serde_json::to_value(result).expect("the result serialises")
}

fn text_of(result: &Value) -> String {
    result["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn is_error(result: &Value) -> bool {
    result["isError"].as_bool().unwrap_or(false)
}

fn pairing_code(status: &str) -> String {
    status
        .lines()
        .find_map(|line| line.strip_prefix("pairing code: "))
        .and_then(|rest| rest.split_whitespace().next())
        .expect("live_status shows the code")
        .to_owned()
}

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/solid.json")
}

/// A page on its own thread. `control` closes it; its thread's result is how it ended.
struct Page {
    control: mpsc::UnboundedSender<()>,
    thread: JoinHandle<Result<(), String>>,
}

fn spawn_page(port: u16, origin: &str, code: &str) -> Page {
    let (control, inbox) = mpsc::unbounded_channel();
    let (origin, code) = (origin.to_owned(), code.to_owned());
    let thread = thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime")
            .block_on(run_page(port, origin, code, inbox))
    });
    Page { control, thread }
}

/// Waits for a page's thread to end, and returns how it ended.
async fn finished(page: Page) -> Result<(), String> {
    tokio::task::spawn_blocking(move || page.thread.join().expect("the page thread"))
        .await
        .expect("the join")
}

/// Connects and says hello. Once attached, it answers the server's requests
/// with a real model until it is closed. A refusal ends it with the reason.
async fn run_page(
    port: u16,
    origin: String,
    code: String,
    mut inbox: mpsc::UnboundedReceiver<()>,
) -> Result<(), String> {
    let mut request = format!("ws://127.0.0.1:{port}")
        .into_client_request()
        .map_err(|e| e.to_string())?;
    request.headers_mut().insert(
        "origin",
        origin.parse().map_err(|_| "a bad origin".to_owned())?,
    );
    let (mut socket, _) = tokio_tungstenite::connect_async(request)
        .await
        .map_err(|e| e.to_string())?;
    let hello = json!({
        "event": "hello",
        "protocol": 1,
        "app": "test",
        "projectName": "Solid",
        "code": code,
    });
    socket
        .send(Message::Text(hello.to_string().into()))
        .await
        .map_err(|e| e.to_string())?;

    let text = std::fs::read_to_string(fixture()).expect("the fixture");
    let project = GraphProject::from_json(&text).expect("the fixture is a project");
    let mut model = GraphModel::with_ids(project, IdSource::Random);

    loop {
        tokio::select! {
            incoming = socket.next() => match incoming {
                Some(Ok(Message::Text(text))) => {
                    let value: Value = serde_json::from_str(&text).expect("JSON from the server");
                    match value["event"].as_str() {
                        Some("attached") => continue,
                        Some("refused") => {
                            return Err(value["reason"].as_str().unwrap_or("refused").to_owned());
                        }
                        _ => {}
                    }
                    let Some(id) = value["id"].as_u64() else { continue };
                    let answer = answer(&mut model, value["method"].as_str().unwrap_or(""), &value["params"]);
                    let reply = match answer {
                        Ok(result) => json!({ "id": id, "result": result }),
                        Err(error) => json!({ "id": id, "error": error }),
                    };
                    socket
                        .send(Message::Text(reply.to_string().into()))
                        .await
                        .map_err(|e| e.to_string())?;
                }
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return Ok(()),
                Some(Ok(_)) => {}
            },
            _ = inbox.recv() => {
                let _ = socket.close(None).await;
                return Ok(());
            }
        }
    }
}

/// The page's side of one request, run on its model.
fn answer(model: &mut GraphModel, method: &str, params: &Value) -> Result<Value, String> {
    match method {
        "apply" => {
            let command: Command =
                serde_json::from_value(params["command"].clone()).map_err(|e| e.to_string())?;
            if matches!(command, Command::Undo | Command::Redo) {
                let moved = if matches!(command, Command::Undo) {
                    model.undo()
                } else {
                    model.redo()
                };
                let counts = model.history_counts();
                return Ok(json!({
                    "moved": moved,
                    "history": { "undo": counts.undo, "redo": counts.redo },
                }));
            }
            let before: Value =
                serde_json::from_str(&project_json_text(model).map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?;
            let applied = model.apply(&command).map_err(|e| e.to_string())?;
            Ok(json!({
                "applied": applied.to_json().map_err(|e| e.to_string())?,
                "before": before,
            }))
        }
        "read" => {
            let query: Query =
                serde_json::from_value(params["query"].clone()).map_err(|e| e.to_string())?;
            let text = model.query_text(&query).map_err(|e| e.to_string())?;
            serde_json::from_str(&text).map_err(|e| e.to_string())
        }
        other => Err(format!("the mock page doesn't answer \"{other}\"")),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_pairing_code_is_refused_and_the_right_one_still_works() {
    let port = free_port();
    let client = connect(port).await;
    let code = pairing_code(&text_of(&call(&client, "live_status", json!({})).await));

    let wrong = if code == "AAAAAAAA" {
        "BBBBBBBB"
    } else {
        "AAAAAAAA"
    };
    let refused = finished(spawn_page(port, ALLOWED_ORIGIN, wrong)).await;
    let reason = refused.expect_err("a wrong code is refused");
    assert!(reason.contains("pairing code is wrong"), "{reason}");

    let page = spawn_page(port, ALLOWED_ORIGIN, &code);
    let attached = call(&client, "live_attach_wait", json!({ "timeout_s": 10 })).await;
    assert!(!is_error(&attached), "{}", text_of(&attached));
    page.control.send(()).expect("the page is running");
    finished(page).await.expect("the page closes cleanly");
    client.cancel().await.expect("stops");
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_origin_is_refused() {
    let port = free_port();
    let client = connect(port).await;
    let code = pairing_code(&text_of(&call(&client, "live_status", json!({})).await));

    let refused = finished(spawn_page(port, "https://evil.example", &code)).await;
    let error = refused.expect_err("an unlisted origin is refused");
    assert!(error.contains("403"), "{error}");

    let status = text_of(&call(&client, "live_status", json!({})).await);
    assert!(status.contains("page: not attached"), "{status}");
    client.cancel().await.expect("stops");
}

#[tokio::test(flavor = "multi_thread")]
async fn second_page_is_refused() {
    let port = free_port();
    let client = connect(port).await;
    let code = pairing_code(&text_of(&call(&client, "live_status", json!({})).await));

    let first = spawn_page(port, ALLOWED_ORIGIN, &code);
    let attached = call(&client, "live_attach_wait", json!({ "timeout_s": 10 })).await;
    assert!(!is_error(&attached), "{}", text_of(&attached));

    let second = finished(spawn_page(port, ALLOWED_ORIGIN, &code)).await;
    let reason = second.expect_err("a second page is refused");
    assert!(reason.contains("already attached"), "{reason}");

    first.control.send(()).expect("the first page is running");
    finished(first)
        .await
        .expect("the first page closes cleanly");
    client.cancel().await.expect("stops");
}

#[tokio::test(flavor = "multi_thread")]
async fn graph_apply_goes_to_the_page_and_its_result_comes_back() {
    let port = free_port();
    let client = connect(port).await;
    let code = pairing_code(&text_of(&call(&client, "live_status", json!({})).await));
    let page = spawn_page(port, ALLOWED_ORIGIN, &code);
    let attached = call(&client, "live_attach_wait", json!({ "timeout_s": 10 })).await;
    assert!(!is_error(&attached), "{}", text_of(&attached));

    // Opening a file is refused while the editor's project is in use.
    let open = call(&client, "project_open", json!({ "path": fixture() })).await;
    assert!(is_error(&open));
    assert!(text_of(&open).contains("live_detach"), "{}", text_of(&open));

    let before = text_of(&call(&client, "graph_read", json!({})).await);
    assert!(before.contains("frag_output("), "{before}");

    let applied = call(
        &client,
        "graph_apply",
        json!({ "commands": [{
            "ref": "t",
            "kind": "addNode",
            "args": { "nodeType": "time", "position": { "x": 0, "y": 300 } }
        }] }),
    )
    .await;
    assert!(!is_error(&applied), "{}", text_of(&applied));
    let answer = text_of(&applied);
    assert!(
        answer.contains("applied 1 command(s) as one undo step: +1 node(s)"),
        "{answer}"
    );

    // The node is in the page's model, so a read through the page sees it.
    let after = text_of(&call(&client, "graph_read", json!({})).await);
    let count = |text: &str| text.matches("time()").count();
    assert!(count(&after) > count(&before), "{after}");

    let undone = call(&client, "undo", json!({})).await;
    assert!(
        text_of(&undone).contains("undid one step"),
        "{}",
        text_of(&undone)
    );
    let reverted = text_of(&call(&client, "graph_read", json!({})).await);
    assert_eq!(count(&reverted), count(&before), "{reverted}");

    page.control.send(()).expect("the page is running");
    finished(page).await.expect("the page closes cleanly");
    client.cancel().await.expect("stops");
}

#[tokio::test(flavor = "multi_thread")]
async fn graph_edit_goes_to_the_page_and_a_dry_run_keeps_nothing() {
    let port = free_port();
    let client = connect(port).await;
    let code = pairing_code(&text_of(&call(&client, "live_status", json!({})).await));
    let page = spawn_page(port, ALLOWED_ORIGIN, &code);
    let attached = call(&client, "live_attach_wait", json!({ "timeout_s": 10 })).await;
    assert!(!is_error(&attached), "{}", text_of(&attached));

    let dry = call(
        &client,
        "graph_edit",
        json!({ "text": "let dry = time().seconds * 3.0", "dry_run": true }),
    )
    .await;
    assert!(!is_error(&dry), "{}", text_of(&dry));
    assert!(text_of(&dry).contains("dry run of"), "{}", text_of(&dry));
    let still = text_of(&call(&client, "graph_read", json!({})).await);
    assert!(!still.contains("dry"), "{still}");

    let edited = call(
        &client,
        "graph_edit",
        json!({ "text": "let tick = time().seconds * 2.0" }),
    )
    .await;
    assert!(!is_error(&edited), "{}", text_of(&edited));
    assert!(text_of(&edited).contains("added:"), "{}", text_of(&edited));
    assert!(text_of(&edited).contains("tick"), "{}", text_of(&edited));
    let after = text_of(&call(&client, "graph_read", json!({})).await);
    assert!(after.contains("let tick ="), "{after}");

    page.control.send(()).expect("the page is running");
    finished(page).await.expect("the page closes cleanly");
    client.cancel().await.expect("stops");
}

#[tokio::test(flavor = "multi_thread")]
async fn disconnect_falls_back_to_headless_with_a_notice() {
    let port = free_port();
    let client = connect(port).await;
    let code = pairing_code(&text_of(&call(&client, "live_status", json!({})).await));
    let page = spawn_page(port, ALLOWED_ORIGIN, &code);
    let attached = call(&client, "live_attach_wait", json!({ "timeout_s": 10 })).await;
    assert!(!is_error(&attached), "{}", text_of(&attached));

    page.control.send(()).expect("the page is running");
    finished(page).await.expect("the page closes cleanly");

    // The server notices the close on its own, so the first call after it may
    // still see the page. Its notice comes with the first call that finds it gone.
    let mut notice = String::new();
    for _ in 0..500 {
        let status = text_of(&call(&client, "live_status", json!({})).await);
        if status.contains("The editor disconnected") {
            notice = status;
            break;
        }
    }
    assert!(notice.contains("headless again"), "{notice}");
    assert!(notice.contains("page: not attached"), "{notice}");

    let info = call(&client, "project_info", json!({})).await;
    assert!(is_error(&info));
    assert!(
        text_of(&info).contains("No project is open"),
        "{}",
        text_of(&info)
    );
    client.cancel().await.expect("stops");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_idle_server_never_takes_the_port_and_the_used_one_listens() {
    let port = free_port();
    let idle = connect(port).await;
    // The idle server has started and holds nothing: the port is still free.
    drop(StdListener::bind(("127.0.0.1", port)).expect("the idle server holds no port"));

    let used = connect(port).await;
    let status = text_of(&call(&used, "live_status", json!({})).await);
    assert!(
        status.contains(&format!("listening on 127.0.0.1:{port}")),
        "{status}"
    );
    let page = spawn_page(port, ALLOWED_ORIGIN, &pairing_code(&status));
    let attached = call(&used, "live_attach_wait", json!({ "timeout_s": 10 })).await;
    assert!(!is_error(&attached), "{}", text_of(&attached));
    page.control.send(()).expect("the page is running");
    finished(page).await.expect("the page closes cleanly");

    // Asked now, the idle server finds the port taken, and says who may hold it.
    let blocked = text_of(&call(&idle, "live_status", json!({})).await);
    assert!(blocked.contains("may hold the port"), "{blocked}");
    assert!(blocked.contains("--live-port"), "{blocked}");
    idle.cancel().await.expect("stops");
    used.cancel().await.expect("stops");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_bind_is_tried_again_on_the_next_call() {
    let port = free_port();
    let holder = StdListener::bind(("127.0.0.1", port)).expect("the port is free");
    let client = connect(port).await;
    let blocked = text_of(&call(&client, "live_status", json!({})).await);
    assert!(blocked.contains("not listening"), "{blocked}");
    assert!(blocked.contains("may hold the port"), "{blocked}");

    drop(holder);
    let listening = text_of(&call(&client, "live_status", json!({})).await);
    assert!(
        listening.contains(&format!("listening on 127.0.0.1:{port}")),
        "{listening}"
    );
    client.cancel().await.expect("stops");
}

#[tokio::test(flavor = "multi_thread")]
async fn port_zero_never_binds() {
    let client = connect(0).await;
    let status = text_of(&call(&client, "live_status", json!({})).await);
    assert!(status.contains("disabled"), "{status}");
    let wait = call(&client, "live_attach_wait", json!({ "timeout_s": 1 })).await;
    assert!(is_error(&wait), "{}", text_of(&wait));
    assert!(text_of(&wait).contains("disabled"), "{}", text_of(&wait));
    client.cancel().await.expect("stops");
}

#[tokio::test(flavor = "multi_thread")]
async fn two_calls_at_once_bind_once() {
    let port = free_port();
    let client = connect(port).await;
    let (first, second) = tokio::join!(
        call(&client, "live_status", json!({})),
        call(&client, "live_status", json!({})),
    );
    for result in [first, second] {
        let status = text_of(&result);
        assert!(
            status.contains(&format!("listening on 127.0.0.1:{port}")),
            "{status}"
        );
    }
    client.cancel().await.expect("stops");
}

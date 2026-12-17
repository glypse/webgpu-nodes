//! Drives the `wgn-lsp` binary over stdio: initialize, didOpen, diagnostics, hover,
//! definition and shutdown. The text has a comment with an emoji before the names the
//! requests ask about, so the positions are UTF-16 as an editor sends them.

use std::io::{BufReader, Write};
use std::process::{Command, Stdio};

use lsp_server::{Message, Notification, Request, RequestId, Response};
use serde_json::{Value, json};

const URI: &str = "file:///scratch/luma.wgn";
const TEXT: &str = "group std-luma \"Luma\" {\n  // 😀 note\n  in rgb: vec3f\n  out luma = dot(rgb, vec3f(0.2126, 0.7152, 0.0722))\n  out bad = missing_value\n}\n";

struct Client {
    child: std::process::Child,
    reader: BufReader<std::process::ChildStdout>,
    next_id: i32,
}

impl Client {
    fn start() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_wgn-lsp"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("wgn-lsp starts");
        let reader = BufReader::new(child.stdout.take().expect("stdout"));
        Self {
            child,
            reader,
            next_id: 1,
        }
    }

    fn send(&mut self, message: Message) {
        let stdin = self.child.stdin.as_mut().expect("stdin");
        message.write(stdin).expect("a message is written");
        stdin.flush().expect("flushed");
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(Message::Notification(Notification::new(
            method.to_owned(),
            params,
        )));
    }

    fn request(&mut self, method: &str, params: Value) -> Response {
        let id = self.next_id;
        self.next_id += 1;
        self.send(Message::Request(Request::new(
            RequestId::from(id),
            method.to_owned(),
            params,
        )));
        loop {
            match self.read() {
                Message::Response(response) if response.id == RequestId::from(id) => {
                    return response;
                }
                _ => continue,
            }
        }
    }

    /// Reads the next message, skipping none: the caller decides what it waits for.
    fn read(&mut self) -> Message {
        Message::read(&mut self.reader)
            .expect("a message is read")
            .expect("the server is still running")
    }

    /// The next `textDocument/publishDiagnostics` for `URI`.
    fn diagnostics(&mut self) -> Vec<Value> {
        loop {
            if let Message::Notification(note) = self.read()
                && note.method == "textDocument/publishDiagnostics"
                && note.params["uri"] == URI
            {
                return note.params["diagnostics"]
                    .as_array()
                    .expect("an array")
                    .clone();
            }
        }
    }
}

/// The result of a response that succeeded.
fn ok(response: &Response) -> &Value {
    response.response_result.as_ref().expect("a result")
}

#[test]
fn the_server_answers_the_core_requests_over_stdio() {
    let mut client = Client::start();

    let init = client.request("initialize", json!({ "capabilities": {}, "rootUri": null }));
    assert!(init.response_result.is_ok(), "{init:?}");
    assert_eq!(ok(&init)["capabilities"]["hoverProvider"], true);
    client.notify("initialized", json!({}));

    client.notify(
        "textDocument/didOpen",
        json!({ "textDocument": { "uri": URI, "languageId": "wgn", "version": 1, "text": TEXT } }),
    );
    let diagnostics = client.diagnostics();
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(diagnostics[0]["code"], "unknown-name");
    // `missing_value` is on the fifth line (zero-based 4).
    assert_eq!(diagnostics[0]["range"]["start"]["line"], 4);

    let hover = client.request(
        "textDocument/hover",
        json!({ "textDocument": { "uri": URI }, "position": { "line": 3, "character": 17 } }),
    );
    let contents = &ok(&hover)["contents"]["value"];
    assert_eq!(contents, "input rgb: vec3f", "{hover:?}");

    let definition = client.request(
        "textDocument/definition",
        json!({ "textDocument": { "uri": URI }, "position": { "line": 3, "character": 17 } }),
    );
    let range = &ok(&definition)["range"];
    assert_eq!(range["start"]["line"], 2, "{definition:?}");

    let shutdown = client.request("shutdown", Value::Null);
    assert!(shutdown.response_result.is_ok());
    client.notify("exit", Value::Null);
    let status = client.child.wait().expect("the server exits");
    assert!(status.success(), "{status:?}");
}

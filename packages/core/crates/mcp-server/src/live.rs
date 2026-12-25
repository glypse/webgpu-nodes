//! The live bridge: a WebSocket on 127.0.0.1 that the open editor connects to.
//! While a page is attached, the project tools go to its `GraphModel` instead
//! of the headless session. The wire format is in `LIVE.md`.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot, watch};
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::{Message, handshake::server::Callback};
use tokio_tungstenite::{WebSocketStream, accept_hdr_async};

/// The protocol version the page and the server must both speak.
pub const PROTOCOL: u64 = 1;
/// The port used when `--live-port` isn't given.
pub const DEFAULT_PORT: u16 = 47821;
/// The origins allowed by default: the deployed editor (GitHub Pages), and Vite's dev and
/// preview servers.
pub const DEFAULT_ORIGINS: [&str; 5] = [
    "https://glypse.github.io",
    "http://localhost:5173",
    "http://127.0.0.1:5173",
    "http://localhost:4173",
    "http://127.0.0.1:4173",
];
/// Wrong codes in a row before the code is replaced.
const MAX_WRONG_CODES: u32 = 5;
/// A wrong code is answered after this delay, and each wrong code in a row waits twice as long
/// as the one before it, up to `MAX_PAIRING_DELAY`. Guesses are judged one at a time, and the
/// delay is served before the next is judged, so opening more connections doesn't speed them up.
const PAIRING_DELAY: Duration = Duration::from_millis(250);
const MAX_PAIRING_DELAY: Duration = Duration::from_secs(30);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);

const DISCONNECTED: &str = "The editor disconnected before it answered. The change may or may not have been made: check with graph_read or project_info.";
const LEFT: &str = "The editor disconnected. This server is headless again and has no project open: call project_open to work on a file.";

/// A request to the page.
struct Call {
    id: u64,
    method: &'static str,
    params: Value,
}

/// The page that is attached.
struct Attached {
    generation: u64,
    project_name: String,
    calls: mpsc::UnboundedSender<Call>,
    /// Dropped to tell the connection to close.
    _detach: oneshot::Sender<()>,
    pending: HashMap<u64, oneshot::Sender<Result<Value, String>>>,
}

/// Where the bridge listens: not yet (it binds on first use), never (port 0), on a port, or
/// not, with the reason, which the next call tries again.
#[derive(Default)]
enum Listen {
    #[default]
    NotStarted,
    Disabled,
    Listening(u16),
    Failed(String),
}

#[derive(Default)]
struct State {
    code: String,
    listen: Listen,
    attached: Option<Attached>,
    generation: u64,
    next_id: u64,
    wrong_codes: u32,
    /// The page changed the project since the last tool call.
    changed: bool,
    /// Messages for the next tool result.
    notices: Vec<String>,
    /// The headless session must drop its project before the next call.
    reset: bool,
}

/// The bridge's shared state. Tool handlers and connection tasks both use it.
pub struct Live {
    /// The port to listen on, 0 for none, and the origins allowed to connect.
    port: u16,
    origins: Arc<[String]>,
    state: Mutex<State>,
    /// Counts attachments, so a waiting tool wakes when a page attaches.
    attaches: watch::Sender<u64>,
    /// Held by the connection whose wrong code is being answered, so the attempts behind it
    /// are checked only once its delay has passed.
    pairing: tokio::sync::Mutex<()>,
    /// Held while the listener is bound, so two calls at once bind once.
    binding: tokio::sync::Mutex<()>,
}

/// The symbols a pairing code is written in: no look-alikes (0, 1, I, O). A power of two, so
/// each random byte picks a symbol without bias.
const CODE_SYMBOLS: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// An eight-symbol pairing code from the system's randomness: 2^40 codes.
pub fn new_code() -> String {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).expect("the system has randomness");
    bytes
        .iter()
        .map(|byte| char::from(CODE_SYMBOLS[usize::from(byte % 32)]))
        .collect()
}

impl Live {
    /// A bridge that will listen on `port` (0 for none) for pages from `origins`. Nothing is
    /// bound until `ensure_listening`.
    pub fn new(port: u16, origins: Vec<String>) -> Self {
        Self {
            port,
            origins: origins.into(),
            state: Mutex::new(State {
                code: new_code(),
                listen: if port == 0 {
                    Listen::Disabled
                } else {
                    Listen::NotStarted
                },
                ..State::default()
            }),
            attaches: watch::channel(0).0,
            pairing: tokio::sync::Mutex::new(()),
            binding: tokio::sync::Mutex::new(()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Binds the listener and serves pages in the background, unless it is already
    /// listening. Called by the tools that show the bridge, so the port is only taken
    /// by a server that is used. A bind that fails is tried again by the next call.
    pub async fn ensure_listening(self: &Arc<Self>) {
        if self.port == 0 {
            return;
        }
        let _binding = self.binding.lock().await;
        if matches!(self.lock().listen, Listen::Listening(_)) {
            return;
        }
        match TcpListener::bind((Ipv4Addr::LOCALHOST, self.port)).await {
            Ok(listener) => {
                let bound = listener.local_addr().map_or(self.port, |addr| addr.port());
                let code = {
                    let mut state = self.lock();
                    state.listen = Listen::Listening(bound);
                    state.code.clone()
                };
                eprintln!(
                    "webgpu-nodes-mcp: live bridge on 127.0.0.1:{bound}; pairing code {code}"
                );
                let live = Arc::clone(self);
                let origins = Arc::clone(&self.origins);
                tokio::spawn(async move {
                    loop {
                        match listener.accept().await {
                            Ok((stream, _)) => {
                                tokio::spawn(serve(
                                    Arc::clone(&live),
                                    stream,
                                    Arc::clone(&origins),
                                ));
                            }
                            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
                        }
                    }
                });
            }
            Err(error) => {
                let message = format!(
                    "can't listen on 127.0.0.1:{}: {error}. Another webgpu-nodes-mcp may hold the port: close the other session that uses the bridge, or start this server with another --live-port and give the editor that port in its Port field.",
                    self.port
                );
                self.lock().listen = Listen::Failed(message);
            }
        }
    }

    pub fn is_attached(&self) -> bool {
        self.lock().attached.is_some()
    }

    pub fn is_listening(&self) -> bool {
        matches!(self.lock().listen, Listen::Listening(_))
    }

    /// The bridge's state and the pairing code, for `live_status`.
    pub fn status(&self) -> String {
        let state = self.lock();
        let mut lines = Vec::new();
        lines.push(match &state.listen {
            Listen::NotStarted => format!(
                "bridge: not listening yet on 127.0.0.1:{}; it starts when live_status or live_attach_wait is called",
                self.port
            ),
            Listen::Disabled => "bridge: disabled (--live-port 0)".to_owned(),
            Listen::Listening(port) => format!("bridge: listening on 127.0.0.1:{port}"),
            Listen::Failed(message) => format!("bridge: not listening: {message}"),
        });
        if matches!(state.listen, Listen::Listening(_)) {
            lines.push(format!(
                "pairing code: {} (the user enters it in the editor's live bridge)",
                state.code
            ));
        }
        lines.push(match &state.attached {
            Some(attached) => format!("page: attached, project \"{}\"", attached.project_name),
            None => "page: not attached; the tools work on the headless project".to_owned(),
        });
        lines.join("\n")
    }

    /// Waits for a page to attach, for at most `timeout`. Returns whether one is attached.
    pub async fn wait_attached(&self, timeout: Duration) -> bool {
        let mut attaches = self.attaches.subscribe();
        let wait = async {
            loop {
                if self.is_attached() {
                    return true;
                }
                if attaches.changed().await.is_err() {
                    return false;
                }
            }
        };
        tokio::time::timeout(timeout, wait).await.unwrap_or(false)
    }

    /// Disconnects the page on the user's or the agent's request. Returns
    /// whether a page was attached.
    pub fn detach(&self) -> bool {
        let mut state = self.lock();
        match state.attached.take() {
            Some(attached) => {
                state.reset = true;
                drop(attached);
                true
            }
            None => false,
        }
    }

    /// Whether the headless session must drop its project now. Clears the flag.
    pub fn take_reset(&self) -> bool {
        std::mem::take(&mut self.lock().reset)
    }

    /// The notices for the next tool result: a disconnect, a change made in the editor.
    pub fn take_notice(&self) -> Option<String> {
        let mut state = self.lock();
        let mut parts = std::mem::take(&mut state.notices);
        if std::mem::take(&mut state.changed) {
            parts.push(
                "The project changed in the editor since your last call: read it again before you rely on earlier ids.".to_owned(),
            );
        }
        (!parts.is_empty()).then(|| parts.join("\n"))
    }

    /// Asks the page for `method`, and waits for its answer.
    pub async fn call(&self, method: &'static str, params: Value) -> Result<Value, String> {
        let (reply, answer) = oneshot::channel();
        let id = {
            let mut state = self.lock();
            let id = state.next_id;
            state.next_id += 1;
            let attached = state.attached.as_mut().ok_or_else(not_attached)?;
            attached.pending.insert(id, reply);
            if attached.calls.send(Call { id, method, params }).is_err() {
                attached.pending.remove(&id);
                return Err(not_attached());
            }
            id
        };
        match tokio::time::timeout(REQUEST_TIMEOUT, answer).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(DISCONNECTED.to_owned()),
            Err(_) => {
                if let Some(attached) = self.lock().attached.as_mut() {
                    attached.pending.remove(&id);
                }
                Err("The editor didn't answer within 60 s. The change may or may not have been made: check with graph_read.".to_owned())
            }
        }
    }

    /// Checks a page's `hello`, and attaches it if it may. A refusal is the reason.
    async fn pair(&self, hello: &str) -> Result<Admission, String> {
        let value = parse_hello(hello)?;
        let given = value["code"].as_str().unwrap_or("");
        // A right code doesn't queue behind wrong guesses that are serving their delay.
        let _turn = if same_code(given, &self.lock().code) {
            None
        } else {
            Some(self.pairing.lock().await)
        };
        let wrong = judge_code(&mut self.lock(), given);
        if let Some(wrong) = wrong {
            tokio::time::sleep(pairing_delay(wrong)).await;
            return Err(
                "The pairing code is wrong. Enter the code that live_status shows.".to_owned(),
            );
        }
        self.attach(&value)
    }

    fn attach(&self, value: &Value) -> Result<Admission, String> {
        let mut state = self.lock();
        if state.attached.is_some() {
            return Err("Another page is already attached to this server.".to_owned());
        }
        state.generation += 1;
        let generation = state.generation;
        let (calls, calls_rx) = mpsc::unbounded_channel();
        let (detach, detach_rx) = oneshot::channel();
        state.attached = Some(Attached {
            generation,
            project_name: value["projectName"]
                .as_str()
                .unwrap_or("untitled")
                .to_owned(),
            calls,
            _detach: detach,
            pending: HashMap::new(),
        });
        state.changed = false;
        drop(state);
        self.attaches.send_modify(|count| *count += 1);
        Ok(Admission {
            generation,
            calls: calls_rx,
            detach: detach_rx,
        })
    }

    /// Handles one message from the page. Returns false when the page is closing.
    fn receive(&self, generation: u64, text: &str) -> bool {
        let Ok(value) = serde_json::from_str::<Value>(text) else {
            return true;
        };
        let mut state = self.lock();
        if !state
            .attached
            .as_ref()
            .is_some_and(|attached| attached.generation == generation)
        {
            return true;
        }
        match value.get("event").and_then(Value::as_str) {
            Some("changed") => {
                // A change the page made for an agent's call is not news.
                let idle = state
                    .attached
                    .as_ref()
                    .is_some_and(|attached| attached.pending.is_empty());
                if idle {
                    state.changed = true;
                }
                return true;
            }
            Some("closing") => return false,
            Some(_) => return true,
            None => {}
        }
        let Some(id) = value["id"].as_u64() else {
            return true;
        };
        let Some(attached) = state.attached.as_mut() else {
            return true;
        };
        if let Some(reply) = attached.pending.remove(&id) {
            let answer = match value.get("error") {
                Some(error) => Err(error
                    .as_str()
                    .unwrap_or("the editor reported an error")
                    .to_owned()),
                None => Ok(value.get("result").cloned().unwrap_or(Value::Null)),
            };
            let _ = reply.send(answer);
        }
        true
    }

    /// Ends the connection of `generation`, if it is still the attached page.
    fn end(&self, generation: u64) {
        let mut state = self.lock();
        if state
            .attached
            .as_ref()
            .is_some_and(|attached| attached.generation == generation)
        {
            state.attached = None;
            state.reset = true;
            state.notices.push(LEFT.to_owned());
        }
    }
}

/// Parses a page's `hello` and checks its event and protocol, but not its code.
fn parse_hello(hello: &str) -> Result<Value, String> {
    let value: Value = serde_json::from_str(hello)
        .map_err(|_| "The first message must be a JSON hello.".to_owned())?;
    if value["event"] != "hello" {
        return Err("The first message must be a hello event.".to_owned());
    }
    if value["protocol"].as_u64() != Some(PROTOCOL) {
        return Err(format!(
            "This server speaks live protocol {PROTOCOL}. Update the editor or the server."
        ));
    }
    Ok(value)
}

/// Judges a pairing code. A right code clears the wrong ones; a wrong one returns how many
/// are now in a row, and the code is replaced every `MAX_WRONG_CODES` of them.
fn judge_code(state: &mut State, given: &str) -> Option<u32> {
    if same_code(given, &state.code) {
        state.wrong_codes = 0;
        return None;
    }
    state.wrong_codes += 1;
    if state.wrong_codes.is_multiple_of(MAX_WRONG_CODES) {
        state.code = new_code();
        eprintln!(
            "webgpu-nodes-mcp: too many wrong pairing codes; the code has changed (see live_status)"
        );
    }
    Some(state.wrong_codes)
}

/// The wait before a wrong code in a row, the `wrong`th, is answered.
fn pairing_delay(wrong: u32) -> Duration {
    let doublings = wrong.saturating_sub(1).min(16);
    PAIRING_DELAY
        .saturating_mul(1u32 << doublings)
        .min(MAX_PAIRING_DELAY)
}

fn not_attached() -> String {
    "No editor is attached. Ask the user to open the editor and enter the pairing code from live_status.".to_owned()
}

/// Compares two codes without stopping at the first difference.
fn same_code(given: &str, expected: &str) -> bool {
    given.len() == expected.len()
        && given
            .bytes()
            .zip(expected.bytes())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

struct Admission {
    generation: u64,
    calls: mpsc::UnboundedReceiver<Call>,
    detach: oneshot::Receiver<()>,
}

/// Accepts a handshake only from the allowed origins.
struct OriginCheck {
    allowed: Arc<[String]>,
}

impl Callback for OriginCheck {
    fn on_request(self, request: &Request, response: Response) -> Result<Response, ErrorResponse> {
        let origin = request
            .headers()
            .get("origin")
            .and_then(|value| value.to_str().ok());
        if origin.is_some_and(|origin| self.allowed.iter().any(|allowed| allowed == origin)) {
            return Ok(response);
        }
        let mut refused =
            ErrorResponse::new(Some("This origin may not open the live bridge.".to_owned()));
        *refused.status_mut() = StatusCode::FORBIDDEN;
        Err(refused)
    }
}

fn event(value: Value) -> Message {
    Message::Text(value.to_string().into())
}

/// One page's connection: the handshake, the pairing, then the requests until it ends.
async fn serve(live: Arc<Live>, stream: TcpStream, origins: Arc<[String]>) {
    let Ok(mut socket) = accept_hdr_async(stream, OriginCheck { allowed: origins }).await else {
        return;
    };
    let hello = match tokio::time::timeout(HELLO_TIMEOUT, socket.next()).await {
        Ok(Some(Ok(Message::Text(text)))) => text.to_string(),
        _ => return,
    };
    let admission = match live.pair(&hello).await {
        Ok(admission) => admission,
        Err(reason) => {
            let _ = socket
                .send(event(json!({ "event": "refused", "reason": reason })))
                .await;
            let _ = socket
                .close(Some(CloseFrame {
                    code: CloseCode::Policy,
                    reason: reason.as_str().into(),
                }))
                .await;
            return;
        }
    };
    let generation = admission.generation;
    if socket
        .send(event(json!({ "event": "attached", "protocol": PROTOCOL })))
        .await
        .is_ok()
    {
        pump(&live, &mut socket, admission).await;
    }
    live.end(generation);
}

/// Sends the requests to the page and hands its messages to `Live`, until it closes.
async fn pump(live: &Live, socket: &mut WebSocketStream<TcpStream>, mut admission: Admission) {
    loop {
        tokio::select! {
            incoming = socket.next() => match incoming {
                Some(Ok(Message::Text(text))) => {
                    if !live.receive(admission.generation, &text) {
                        break;
                    }
                }
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                Some(Ok(_)) => {}
            },
            call = admission.calls.recv() => match call {
                Some(call) => {
                    let frame = json!({ "id": call.id, "method": call.method, "params": call.params });
                    if socket.send(event(frame)).await.is_err() {
                        break;
                    }
                }
                None => break,
            },
            _ = &mut admission.detach => {
                let _ = socket.close(None).await;
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CODE_SYMBOLS, MAX_PAIRING_DELAY, PAIRING_DELAY, State, judge_code, new_code, pairing_delay,
        same_code,
    };
    use std::time::Duration;

    #[test]
    fn each_wrong_code_in_a_row_waits_twice_as_long_up_to_the_cap() {
        let delays: Vec<Duration> = (1..=9).map(pairing_delay).collect();
        assert_eq!(delays[0], PAIRING_DELAY);
        assert_eq!(delays[1], PAIRING_DELAY * 2);
        assert_eq!(delays[2], PAIRING_DELAY * 4);
        assert_eq!(delays[7], MAX_PAIRING_DELAY);
        assert_eq!(delays[8], MAX_PAIRING_DELAY);
        assert_eq!(pairing_delay(u32::MAX), MAX_PAIRING_DELAY);
    }

    #[test]
    fn a_right_code_clears_the_wrong_ones() {
        let mut state = State {
            code: "AAAAAAAA".to_owned(),
            ..State::default()
        };
        assert_eq!(judge_code(&mut state, "BBBBBBBB"), Some(1));
        assert_eq!(judge_code(&mut state, "BBBBBBBC"), Some(2));
        assert_eq!(judge_code(&mut state, "AAAAAAAA"), None);
        assert_eq!(state.wrong_codes, 0);
        assert_eq!(judge_code(&mut state, "BBBBBBBB"), Some(1));
    }

    #[test]
    fn the_code_changes_every_fifth_wrong_one_without_resetting_the_delay() {
        let mut state = State {
            code: "AAAAAAAA".to_owned(),
            ..State::default()
        };
        for _ in 0..4 {
            judge_code(&mut state, "BBBBBBBB");
        }
        assert_eq!(state.code, "AAAAAAAA");
        assert_eq!(judge_code(&mut state, "BBBBBBBB"), Some(5));
        assert_ne!(state.code, "AAAAAAAA");
        assert_eq!(judge_code(&mut state, "BBBBBBBB"), Some(6));
    }

    #[test]
    fn wrong_codes_never_lock_out_the_right_one() {
        let mut state = State {
            code: "AAAAAAAA".to_owned(),
            ..State::default()
        };
        for _ in 0..100 {
            assert!(judge_code(&mut state, "BBBBBBBB").is_some());
        }
        let code = state.code.clone();
        assert_eq!(judge_code(&mut state, &code), None);
    }

    #[test]
    fn a_code_is_eight_symbols_from_the_alphabet() {
        let code = new_code();
        assert_eq!(code.len(), 8);
        assert!(code.bytes().all(|byte| CODE_SYMBOLS.contains(&byte)));
    }

    #[test]
    fn codes_compare_exactly() {
        assert!(same_code("ABCDEFGH", "ABCDEFGH"));
        assert!(!same_code("ABCDEFGJ", "ABCDEFGH"));
        assert!(!same_code("ABCDEFG", "ABCDEFGH"));
    }

    #[tokio::test]
    async fn a_right_code_is_admitted_while_wrong_guesses_hold_the_queue() {
        let live = super::Live::new(super::DEFAULT_PORT, Vec::new());
        let code = live.lock().code.clone();
        let _queued_guess = live.pairing.lock().await;
        let hello = format!(
            r#"{{"event":"hello","protocol":{},"code":"{code}"}}"#,
            super::PROTOCOL
        );
        let admitted = tokio::time::timeout(Duration::from_secs(1), live.pair(&hello)).await;
        assert!(matches!(admitted, Ok(Ok(_))));
    }
}

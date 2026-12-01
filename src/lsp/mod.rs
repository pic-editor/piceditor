//! Language servers (LSP): diagnostics, completion, hover, go to definition
//! and formatting.
//!
//! Threading: each server process gets a writer thread (fed through a
//! channel, so the main thread never blocks on a full pipe) and a reader
//! thread that parses messages and hands them to the App's `notify` callback
//! as [`LspMessage`]s. The App passes those back to [`LspManager::handle`] on
//! the main thread, which is the only place server state changes.
//!
//! Positions are always UTF-16 code units (the only encoding we offer to
//! servers), which is what [`position_to_byte`] and [`byte_to_position`] use.

#![allow(dead_code, unused_imports)]

mod config;
mod protocol;
mod text;
mod types;

pub use config::{KNOWN_SERVERS, ServerConfig, search_path, servers_by_language};
pub use text::{byte_to_position, position_to_byte};
pub use types::{CompletionItem, Diagnostic, Position, Range, Severity, TextEdit};

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::document::{Document, TextChange};
use crate::language::Language;
use protocol::{FrameDecoder, path_to_uri, uri_to_path};

/// How long `shutdown` waits for servers to answer the `shutdown` request.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(500);
/// How long `shutdown` then waits for processes to exit before killing them.
const EXIT_TIMEOUT: Duration = Duration::from_millis(300);

/// JSON-RPC error codes that mean "never mind" rather than a real failure.
const REQUEST_CANCELLED: i64 = -32800;
const CONTENT_MODIFIED: i64 = -32801;
const SERVER_CANCELLED: i64 = -32802;

/// A message from a server's reader thread. Opaque: hand it to
/// [`LspManager::handle`] on the main thread.
#[derive(Debug)]
pub struct LspMessage {
    server: u64,
    event: Event,
}

#[derive(Debug)]
enum Event {
    Message(Value),
    Exited(String),
    /// The background PATH lookup finished.
    LookupDone,
}

impl LspMessage {
    fn lookup_done() -> Self {
        LspMessage { server: 0, event: Event::LookupDone }
    }
}

/// Something the App should react to, produced by [`LspManager::handle`].
#[derive(Clone, Debug, PartialEq)]
pub enum LspUpdate {
    /// Replaces all diagnostics of `path`.
    Diagnostics { path: PathBuf, diagnostics: Vec<Diagnostic> },
    /// Answer to [`LspManager::completion`] request `request` (maybe empty).
    Completion { request: u64, path: PathBuf, items: Vec<CompletionItem> },
    /// Answer to [`LspManager::hover`]; `text` is empty when there is nothing to show.
    Hover { request: u64, text: String },
    /// Answer to [`LspManager::definition`] (maybe empty).
    Definition { request: u64, locations: Vec<(PathBuf, Range)> },
    /// Answer to [`LspManager::formatting`]; edits refer to the text the
    /// request was made on.
    Formatting { request: u64, path: PathBuf, edits: Vec<TextEdit> },
    /// A server started, failed or exited: re-read [`LspManager::status`].
    StatusChanged,
    /// Worth showing in the Status bar briefly.
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerStatus {
    /// No server configured (or it is disabled) for this language.
    NotConfigured,
    /// The configured command isn't on PATH.
    NotInstalled,
    /// Installed, but not running: no Document of the language opened yet.
    Idle,
    /// Started, waiting for its `initialize` answer.
    Starting,
    Ready,
    /// Failed to start, crashed or exited; not restarted automatically.
    Failed(String),
}

/// Servers are identified by their command line, so languages configured
/// with the same command (e.g. C and C++) share one process.
type ServerKey = (String, Vec<String>);

#[derive(Default)]
struct Capabilities {
    incremental: bool,
    save_includes_text: bool,
    completion: bool,
    hover: bool,
    definition: bool,
    formatting: bool,
}

impl Capabilities {
    fn from_value(caps: &Value) -> Self {
        let provided = |v: &Value| match v {
            Value::Bool(b) => *b,
            Value::Object(_) => true,
            _ => false,
        };
        let sync = &caps["textDocumentSync"];
        let (change, save_includes_text) = match sync {
            Value::Number(n) => (n.as_u64().unwrap_or(0), false),
            Value::Object(_) => (sync["change"].as_u64().unwrap_or(0), sync["save"]["includeText"].as_bool().unwrap_or(false)),
            _ => (0, false),
        };
        Capabilities {
            incremental: change == 2,
            save_includes_text,
            completion: provided(&caps["completionProvider"]),
            hover: provided(&caps["hoverProvider"]),
            definition: provided(&caps["definitionProvider"]),
            formatting: provided(&caps["documentFormattingProvider"]),
        }
    }
}

enum Pending {
    Initialize,
    Completion(PathBuf),
    Hover,
    Definition,
    Formatting(PathBuf),
}

/// Lets the reader thread tell `shutdown` that the `shutdown` request was answered.
#[derive(Default)]
struct ShutdownSignal {
    /// Request id of `shutdown`; 0 until it is sent.
    id: AtomicU64,
    acked: Mutex<bool>,
    cond: Condvar,
}

impl ShutdownSignal {
    fn is_answer(&self, msg: &Value) -> bool {
        let id = self.id.load(Ordering::SeqCst);
        id != 0 && msg.get("method").is_none() && msg.get("id").and_then(Value::as_u64) == Some(id)
    }

    fn ack(&self) {
        *self.acked.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.cond.notify_all();
    }

    fn wait_until(&self, deadline: Instant) {
        let mut acked = self.acked.lock().unwrap_or_else(|e| e.into_inner());
        while !*acked {
            let now = Instant::now();
            if now >= deadline {
                return;
            }
            acked = match self.cond.wait_timeout(acked, deadline - now) {
                Ok((guard, _)) => guard,
                Err(e) => e.into_inner().0,
            };
        }
    }
}

struct Process {
    child: Child,
    /// Frames for the writer thread; dropping it closes the server's stdin.
    tx: Option<Sender<Vec<u8>>>,
    shutdown: Arc<ShutdownSignal>,
}

impl Process {
    fn send(&self, msg: &Value) {
        if let Some(tx) = &self.tx {
            // A dead writer means the server is gone; the reader reports that.
            let _ = tx.send(protocol::encode(msg));
        }
    }

    fn kill(&mut self) {
        self.tx = None;
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Server {
    /// The command, for messages.
    name: String,
    /// Matches [`LspMessage::server`] to this server.
    generation: u64,
    status: ServerStatus,
    process: Option<Process>,
    caps: Capabilities,
    /// Messages produced before `initialize` was answered.
    queue: Vec<Value>,
    pending: HashMap<u64, Pending>,
    /// `settings` from the config, served for `workspace/configuration`.
    settings: Value,
}

impl Server {
    fn send_now(&self, msg: &Value) {
        if let Some(p) = &self.process {
            p.send(msg);
        }
    }

    /// Sends `msg`, or queues it while the server is starting.
    fn deliver(&mut self, msg: Value) {
        match self.status {
            ServerStatus::Ready => self.send_now(&msg),
            ServerStatus::Starting => self.queue.push(msg),
            _ => {}
        }
    }

    fn fail(&mut self, reason: String) {
        if let Some(mut p) = self.process.take() {
            p.kill();
        }
        self.status = ServerStatus::Failed(reason);
        self.queue.clear();
        self.pending.clear();
    }
}

struct OpenDoc {
    server: ServerKey,
    uri: String,
    language: Language,
}

/// The part of `settings` a server asks for: `section` is a dotted path like
/// `"rust-analyzer.cargo"`; none means everything.
fn settings_section(settings: &Value, section: Option<&str>) -> Value {
    let Some(section) = section.filter(|s| !s.is_empty()) else { return settings.clone() };
    let mut v = settings;
    for part in section.split('.') {
        match v.get(part) {
            Some(next) => v = next,
            None => return Value::Null,
        }
    }
    v.clone()
}

fn notification(method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "method": method, "params": params})
}

fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Runs language servers for the Documents of a Project.
pub struct LspManager {
    configs: HashMap<String, ServerConfig>,
    root: PathBuf,
    notify: Arc<dyn Fn(LspMessage) + Send + Sync>,
    servers: HashMap<ServerKey, Server>,
    docs: HashMap<PathBuf, OpenDoc>,
    /// Where each configured command was found on PATH (None = not installed).
    /// Filled by a background thread: PATH entries can live on slow mounts, so
    /// the UI thread never searches PATH itself.
    installed: Arc<std::sync::Mutex<HashMap<String, Option<PathBuf>>>>,
    next_id: u64,
    next_generation: u64,
}

impl LspManager {
    /// `servers` maps language config keys to servers (see [`servers_by_language`]);
    /// `root` is the Project folder.
    /// `notify` is called from background threads for every server message.
    pub fn new(servers: HashMap<String, ServerConfig>, root: PathBuf, notify: Arc<dyn Fn(LspMessage) + Send + Sync>) -> Self {
        let manager = LspManager {
            configs: servers,
            root,
            notify,
            servers: HashMap::new(),
            docs: HashMap::new(),
            installed: Arc::default(),
            next_id: 1,
            next_generation: 1,
        };
        manager.look_up_commands();
        manager
    }

    /// Checks, on a background thread, whether configured commands exist.
    fn look_up_commands(&self) {
        let known = self.installed.lock().unwrap();
        let mut commands: Vec<String> =
            self.configs.values().filter(|c| c.enabled && !known.contains_key(&c.command)).map(|c| c.command.clone()).collect();
        drop(known);
        commands.sort();
        commands.dedup();
        if commands.is_empty() {
            return;
        }
        let cache = self.installed.clone();
        let notify_done = self.notify.clone();
        std::thread::spawn(move || {
            for c in commands {
                let found = config::find_command(&c);
                cache.lock().unwrap().insert(c, found);
            }
            notify_done(LspMessage::lookup_done());
        });
    }

    /// Applies a new configuration. Servers whose command and args didn't
    /// change keep running; if only their `settings` changed they get
    /// `workspace/didChangeConfiguration`. Servers no longer configured are
    /// stopped. Returns the Documents that were closed because their server
    /// went away or changed, so the caller can open them again.
    pub fn update_configs(&mut self, new: HashMap<String, ServerConfig>) -> Vec<PathBuf> {
        self.configs = new;
        self.look_up_commands();
        let moved: Vec<PathBuf> =
            self.docs.iter().filter(|(_, d)| self.server_key(d.language).as_ref() != Some(&d.server)).map(|(p, _)| p.clone()).collect();
        for p in &moved {
            self.did_close(p);
        }
        let keys: Vec<ServerKey> = self.servers.keys().cloned().collect();
        for k in keys {
            match self.config_for(&k).map(|c| c.settings.clone()) {
                None => {
                    if let Some(mut s) = self.servers.remove(&k)
                        && let Some(mut p) = s.process.take()
                    {
                        p.kill();
                    }
                }
                Some(settings) => {
                    let s = self.servers.get_mut(&k).expect("key from servers");
                    if s.settings != settings {
                        s.settings = settings.clone();
                        s.deliver(notification("workspace/didChangeConfiguration", json!({"settings": settings})));
                    }
                }
            }
        }
        moved
    }

    /// Blocks until the background PATH lookup has checked every command.
    #[cfg(test)]
    pub fn wait_for_lookup(&self) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let wanted: Vec<&String> = self.configs.values().filter(|c| c.enabled).map(|c| &c.command).collect();
        while std::time::Instant::now() < deadline {
            if wanted.iter().all(|c| self.installed.lock().unwrap().contains_key(*c)) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    fn server_key(&self, language: Language) -> Option<ServerKey> {
        let config = self.configs.get(language.config_key())?;
        (config.enabled && !config.command.trim().is_empty()).then(|| (config.command.clone(), config.args.clone()))
    }

    pub fn status(&self, language: Language) -> ServerStatus {
        let Some(key) = self.server_key(language) else { return ServerStatus::NotConfigured };
        if let Some(server) = self.servers.get(&key) {
            return server.status.clone();
        }
        match self.installed.lock().unwrap().get(&key.0) {
            Some(None) => ServerStatus::NotInstalled,
            // Found, or still being looked up in the background.
            _ => ServerStatus::Idle,
        }
    }

    /// Tells the server about a newly opened Document, starting the server
    /// first if this is the first Document of its language.
    pub fn did_open(&mut self, path: &Path, language: Language, doc: &Document) {
        let Some(key) = self.server_key(language) else { return };
        if self.docs.contains_key(path) || !self.ensure_server(&key) {
            return;
        }
        let uri = path_to_uri(&self.absolute(path));
        let params = json!({"textDocument": {
            "uri": uri, "languageId": language.lsp_id(), "version": doc.version, "text": lossy(&doc.text_bytes()),
        }});
        self.docs.insert(path.to_path_buf(), OpenDoc { server: key.clone(), uri, language });
        if let Some(server) = self.servers.get_mut(&key) {
            server.deliver(notification("textDocument/didOpen", params));
        }
    }

    /// Sends the edits in `changes` (from `Document::take_changes`, already
    /// applied to `doc`).
    pub fn did_change(&mut self, path: &Path, doc: &Document, changes: &[TextChange]) {
        if changes.is_empty() {
            return;
        }
        let Some(open) = self.docs.get(path) else { return };
        let Some(server) = self.servers.get_mut(&open.server) else { return };
        // Before `initialize` is answered we don't know whether the server
        // accepts incremental changes; full text is always accepted.
        let content_changes = if server.status == ServerStatus::Ready && server.caps.incremental && changes.len() == 1 {
            text::change_event(doc, &changes[0])
        } else {
            json!({"text": lossy(&doc.text_bytes())})
        };
        let params = json!({
            "textDocument": {"uri": open.uri, "version": doc.version},
            "contentChanges": [content_changes],
        });
        server.deliver(notification("textDocument/didChange", params));
    }

    pub fn did_save(&mut self, path: &Path, doc: &Document) {
        let Some(open) = self.docs.get(path) else { return };
        let Some(server) = self.servers.get_mut(&open.server) else { return };
        let mut params = json!({"textDocument": {"uri": open.uri}});
        if server.caps.save_includes_text {
            params["text"] = Value::String(lossy(&doc.text_bytes()));
        }
        server.deliver(notification("textDocument/didSave", params));
    }

    /// Whether a server has the Document at `path` open.
    pub fn is_open(&self, path: &Path) -> bool {
        self.docs.contains_key(path)
    }

    pub fn did_close(&mut self, path: &Path) {
        let Some(open) = self.docs.remove(path) else { return };
        if let Some(server) = self.servers.get_mut(&open.server) {
            server.deliver(notification("textDocument/didClose", json!({"textDocument": {"uri": open.uri}})));
        }
    }

    /// Requests completions at byte offset `pos`. Returns the request id, or
    /// `None` if no server can answer.
    pub fn completion(&mut self, path: &Path, doc: &Document, pos: usize) -> Option<u64> {
        let extra = json!({"context": {"triggerKind": 1}});
        self.position_request(path, doc, pos, "textDocument/completion", |c| c.completion, extra, |p| Pending::Completion(p.to_path_buf()))
    }

    pub fn hover(&mut self, path: &Path, doc: &Document, pos: usize) -> Option<u64> {
        self.position_request(path, doc, pos, "textDocument/hover", |c| c.hover, json!({}), |_| Pending::Hover)
    }

    pub fn definition(&mut self, path: &Path, doc: &Document, pos: usize) -> Option<u64> {
        self.position_request(path, doc, pos, "textDocument/definition", |c| c.definition, json!({}), |_| Pending::Definition)
    }

    pub fn formatting(&mut self, path: &Path, doc: &Document, tab_size: u32, insert_spaces: bool) -> Option<u64> {
        let _ = doc;
        let (key, uri) = self.request_target(path, |c| c.formatting)?;
        let params = json!({
            "textDocument": {"uri": uri},
            "options": {"tabSize": tab_size, "insertSpaces": insert_spaces},
        });
        self.request(&key, "textDocument/formatting", params, Pending::Formatting(path.to_path_buf()))
    }

    /// Processes a message from a server thread.
    pub fn handle(&mut self, msg: LspMessage) -> Vec<LspUpdate> {
        if matches!(msg.event, Event::LookupDone) {
            return vec![LspUpdate::StatusChanged];
        }
        let Some(key) = self.servers.iter().find(|(_, s)| s.generation == msg.server).map(|(k, _)| k.clone()) else {
            return Vec::new();
        };
        match msg.event {
            Event::Exited(reason) => self.server_exited(&key, reason),
            Event::Message(value) => self.handle_message(&key, value),
            Event::LookupDone => Vec::new(),
        }
    }

    /// Asks every server to shut down and exit, waiting briefly, then kills
    /// what is left. Blocks for at most about 0.8 s.
    pub fn shutdown(&mut self) {
        self.docs.clear();
        let mut running = Vec::new();
        for (_, mut server) in self.servers.drain() {
            let Some(process) = server.process.take() else { continue };
            let ready = server.status == ServerStatus::Ready;
            if ready {
                let id = self.next_id;
                self.next_id += 1;
                process.shutdown.id.store(id, Ordering::SeqCst);
                process.send(&json!({"jsonrpc": "2.0", "id": id, "method": "shutdown"}));
            }
            running.push((ready, process));
        }
        let deadline = Instant::now() + SHUTDOWN_TIMEOUT;
        for (ready, process) in &mut running {
            if *ready {
                process.shutdown.wait_until(deadline);
                process.send(&json!({"jsonrpc": "2.0", "method": "exit"}));
            }
            process.tx = None;
        }
        let deadline = Instant::now() + EXIT_TIMEOUT;
        for (_, mut process) in running {
            while Instant::now() < deadline && matches!(process.child.try_wait(), Ok(None)) {
                thread::sleep(Duration::from_millis(10));
            }
            process.kill();
        }
    }

    // ---- internals ---------------------------------------------------------

    fn absolute(&self, path: &Path) -> PathBuf {
        if path.is_absolute() { path.to_path_buf() } else { self.root.join(path) }
    }

    fn path_for_uri(&self, uri: &str) -> Option<PathBuf> {
        match self.docs.iter().find(|(_, d)| d.uri == uri) {
            Some((path, _)) => Some(path.clone()),
            None => uri_to_path(uri),
        }
    }

    /// Whether the server for `key` is running or starting, starting it if needed.
    fn ensure_server(&mut self, key: &ServerKey) -> bool {
        if let Some(server) = self.servers.get(key) {
            return matches!(server.status, ServerStatus::Starting | ServerStatus::Ready);
        }
        let known = self.installed.lock().unwrap().get(&key.0).cloned();
        let exe = match known {
            Some(found) => found,
            None => {
                // The background lookup hasn't reached this command yet.
                let found = config::find_command(&key.0);
                self.installed.lock().unwrap().insert(key.0.clone(), found.clone());
                found
            }
        };
        let Some(exe) = exe else { return false };
        let generation = self.next_generation;
        self.next_generation += 1;
        let config = self.config_for(key);
        let (settings, init_options) = config.map_or((Value::Null, Value::Null), |c| (c.settings.clone(), c.init_options.clone()));
        let mut server = Server {
            name: key.0.clone(),
            generation,
            status: ServerStatus::Starting,
            process: None,
            caps: Capabilities::default(),
            queue: Vec::new(),
            pending: HashMap::new(),
            settings,
        };
        match self.spawn(&exe, &key.1, generation) {
            Ok(process) => {
                let id = self.next_id;
                self.next_id += 1;
                server.pending.insert(id, Pending::Initialize);
                process.send(&json!({"jsonrpc": "2.0", "id": id, "method": "initialize", "params": self.initialize_params(&init_options)}));
                server.process = Some(process);
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                self.installed.lock().unwrap().insert(key.0.clone(), None);
                return false;
            }
            Err(e) => server.status = ServerStatus::Failed(e.to_string()),
        }
        let started = server.status == ServerStatus::Starting;
        self.servers.insert(key.clone(), server);
        started
    }

    fn spawn(&self, exe: &Path, args: &[String], generation: u64) -> std::io::Result<Process> {
        let mut cmd = Command::new(exe);
        cmd.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        if self.root.is_dir() {
            cmd.current_dir(&self.root);
        }
        // Keep terminal signals (e.g. Ctrl+Z's SIGTSTP) away from servers.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        let mut child = cmd.spawn()?;
        let stdin = child.stdin.take().expect("stdin is piped");
        let stdout = child.stdout.take().expect("stdout is piped");
        let shutdown = Arc::new(ShutdownSignal::default());
        let (tx, rx) = mpsc::channel();
        let notify = self.notify.clone();
        let signal = shutdown.clone();
        let threads = thread::Builder::new()
            .name("lsp-writer".into())
            .spawn(move || write_loop(stdin, rx))
            .and_then(|_| thread::Builder::new().name("lsp-reader".into()).spawn(move || read_loop(stdout, generation, notify, signal)));
        let mut process = Process { child, tx: Some(tx), shutdown };
        if let Err(e) = threads {
            process.kill();
            return Err(e);
        }
        Ok(process)
    }

    /// The config of any language served by `key` (they share one table).
    fn config_for(&self, key: &ServerKey) -> Option<&ServerConfig> {
        self.configs.values().find(|c| c.enabled && c.command == key.0 && c.args == key.1)
    }

    fn initialize_params(&self, init_options: &Value) -> Value {
        let mut params = self.base_initialize_params();
        if !init_options.is_null() {
            params["initializationOptions"] = init_options.clone();
        }
        params
    }

    fn base_initialize_params(&self) -> Value {
        let root_uri = path_to_uri(&self.root);
        let name = self.root.file_name().map_or_else(|| self.root.display().to_string(), |n| n.to_string_lossy().into_owned());
        json!({
            "processId": std::process::id(),
            "clientInfo": {"name": "pic-editor", "version": env!("CARGO_PKG_VERSION")},
            "rootPath": self.root.to_string_lossy(),
            "rootUri": root_uri,
            "workspaceFolders": [{"uri": root_uri, "name": name}],
            "capabilities": {
                "general": {"positionEncodings": ["utf-16"]},
                "window": {"workDoneProgress": false},
                "workspace": {"configuration": true, "didChangeConfiguration": {"dynamicRegistration": false},
                              "workspaceFolders": true, "applyEdit": false},
                "textDocument": {
                    "synchronization": {"dynamicRegistration": false, "didSave": true},
                    "completion": {
                        "contextSupport": true,
                        "completionItem": {"snippetSupport": false, "insertReplaceSupport": false,
                                           "documentationFormat": ["plaintext"]},
                    },
                    "hover": {"contentFormat": ["plaintext", "markdown"]},
                    "definition": {"linkSupport": true},
                    "formatting": {"dynamicRegistration": false},
                    "publishDiagnostics": {"relatedInformation": false},
                },
            },
        })
    }

    /// Server key and URI for a request on `path`, if its server may support it.
    fn request_target(&self, path: &Path, supported: fn(&Capabilities) -> bool) -> Option<(ServerKey, String)> {
        let open = self.docs.get(path)?;
        let server = self.servers.get(&open.server)?;
        let ok = match server.status {
            ServerStatus::Ready => supported(&server.caps),
            ServerStatus::Starting => true,
            _ => false,
        };
        ok.then(|| (open.server.clone(), open.uri.clone()))
    }

    #[allow(clippy::too_many_arguments)]
    fn position_request(
        &mut self,
        path: &Path,
        doc: &Document,
        pos: usize,
        method: &str,
        supported: fn(&Capabilities) -> bool,
        extra: Value,
        pending: impl FnOnce(&Path) -> Pending,
    ) -> Option<u64> {
        let (key, uri) = self.request_target(path, supported)?;
        let mut params = json!({"textDocument": {"uri": uri}, "position": byte_to_position(doc, pos)});
        if let (Value::Object(params), Value::Object(extra)) = (&mut params, extra) {
            params.extend(extra);
        }
        self.request(&key, method, params, pending(path))
    }

    fn request(&mut self, key: &ServerKey, method: &str, params: Value, pending: Pending) -> Option<u64> {
        let server = self.servers.get_mut(key)?;
        if !matches!(server.status, ServerStatus::Starting | ServerStatus::Ready) {
            return None;
        }
        let id = self.next_id;
        self.next_id += 1;
        server.pending.insert(id, pending);
        server.deliver(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        Some(id)
    }

    fn server_exited(&mut self, key: &ServerKey, reason: String) -> Vec<LspUpdate> {
        let Some(server) = self.servers.get_mut(key) else { return Vec::new() };
        let Some(process) = &mut server.process else { return Vec::new() };
        let reason = match process.child.try_wait() {
            Ok(Some(status)) if !status.success() => format!("{reason} ({status})"),
            _ => reason,
        };
        let message = format!("{}: {reason}", server.name);
        server.fail(reason);
        self.docs.retain(|_, d| d.server != *key);
        vec![LspUpdate::StatusChanged, LspUpdate::Error(message)]
    }

    fn handle_message(&mut self, key: &ServerKey, msg: Value) -> Vec<LspUpdate> {
        let method = msg.get("method").and_then(Value::as_str);
        match (method, msg.get("id")) {
            (Some(method), Some(id)) => {
                self.answer_server_request(key, method, id.clone(), &msg["params"]);
                Vec::new()
            }
            (Some(method), None) => self.handle_notification(method, &msg["params"]),
            (None, Some(id)) => match id.as_u64() {
                Some(id) => self.handle_response(key, id, &msg),
                None => Vec::new(),
            },
            (None, None) => Vec::new(),
        }
    }

    fn answer_server_request(&self, key: &ServerKey, method: &str, id: Value, params: &Value) {
        let result = match method {
            "workspace/configuration" => {
                let settings = self.servers.get(key).map_or(&Value::Null, |s| &s.settings);
                let items = params["items"].as_array().cloned().unwrap_or_default();
                Ok(Value::Array(items.iter().map(|item| settings_section(settings, item["section"].as_str())).collect()))
            }
            "window/workDoneProgress/create" | "client/registerCapability" | "client/unregisterCapability" => Ok(Value::Null),
            "workspace/workspaceFolders" => {
                let name = self.root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                Ok(json!([{"uri": path_to_uri(&self.root), "name": name}]))
            }
            "workspace/applyEdit" => Ok(json!({"applied": false})),
            _ => Err(json!({"code": -32601, "message": format!("unsupported method {method}")})),
        };
        let reply = match result {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err(error) => json!({"jsonrpc": "2.0", "id": id, "error": error}),
        };
        if let Some(server) = self.servers.get(key) {
            server.send_now(&reply);
        }
    }

    fn handle_notification(&self, method: &str, params: &Value) -> Vec<LspUpdate> {
        match method {
            "textDocument/publishDiagnostics" => {
                let Some(path) = params["uri"].as_str().and_then(|uri| self.path_for_uri(uri)) else {
                    return Vec::new();
                };
                vec![LspUpdate::Diagnostics { path, diagnostics: types::parse_diagnostics(&params["diagnostics"]) }]
            }
            // Only errors (type 1); the rest is chatter.
            "window/showMessage" if params["type"].as_u64() == Some(1) => {
                vec![LspUpdate::Error(params["message"].as_str().unwrap_or("language server error").to_string())]
            }
            _ => Vec::new(),
        }
    }

    fn handle_response(&mut self, key: &ServerKey, id: u64, msg: &Value) -> Vec<LspUpdate> {
        let Some(server) = self.servers.get_mut(key) else { return Vec::new() };
        let Some(pending) = server.pending.remove(&id) else { return Vec::new() };
        if let Some(error) = msg.get("error") {
            let message = error["message"].as_str().unwrap_or("request failed").to_string();
            if let Pending::Initialize = pending {
                let update = LspUpdate::Error(format!("{}: {message}", server.name));
                server.fail(message);
                self.docs.retain(|_, d| d.server != *key);
                return vec![LspUpdate::StatusChanged, update];
            }
            if matches!(error["code"].as_i64(), Some(REQUEST_CANCELLED | CONTENT_MODIFIED | SERVER_CANCELLED)) {
                return Vec::new();
            }
            return vec![LspUpdate::Error(format!("{}: {message}", server.name))];
        }
        let result = msg.get("result").unwrap_or(&Value::Null);
        let update = match pending {
            Pending::Initialize => {
                server.caps = Capabilities::from_value(&result["capabilities"]);
                server.status = ServerStatus::Ready;
                server.send_now(&notification("initialized", json!({})));
                if !server.settings.is_null() {
                    let settings = server.settings.clone();
                    server.send_now(&notification("workspace/didChangeConfiguration", json!({"settings": settings})));
                }
                for queued in std::mem::take(&mut server.queue) {
                    server.send_now(&queued);
                }
                LspUpdate::StatusChanged
            }
            Pending::Completion(path) => LspUpdate::Completion { request: id, path, items: types::parse_completion(result) },
            Pending::Hover => LspUpdate::Hover { request: id, text: types::parse_hover(result) },
            Pending::Definition => {
                let locations =
                    types::parse_locations(result).into_iter().filter_map(|(uri, range)| Some((self.path_for_uri(&uri)?, range))).collect();
                LspUpdate::Definition { request: id, locations }
            }
            Pending::Formatting(path) => LspUpdate::Formatting { request: id, path, edits: types::parse_text_edits(result) },
        };
        vec![update]
    }
}

impl Drop for LspManager {
    fn drop(&mut self) {
        for server in self.servers.values_mut() {
            if let Some(mut process) = server.process.take() {
                process.kill();
            }
        }
    }
}

fn write_loop(mut stdin: ChildStdin, rx: Receiver<Vec<u8>>) {
    for frame in rx {
        if stdin.write_all(&frame).and_then(|()| stdin.flush()).is_err() {
            break;
        }
    }
}

fn read_loop(mut stdout: ChildStdout, generation: u64, notify: Arc<dyn Fn(LspMessage) + Send + Sync>, shutdown: Arc<ShutdownSignal>) {
    let mut decoder = FrameDecoder::default();
    let mut buf = vec![0u8; 64 * 1024];
    let reason = 'read: loop {
        let n = match stdout.read(&mut buf) {
            Ok(0) => break "server exited".to_string(),
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => break e.to_string(),
        };
        decoder.push(&buf[..n]);
        loop {
            match decoder.next_message() {
                Ok(Some(body)) => {
                    let Ok(value) = serde_json::from_slice::<Value>(&body) else { continue };
                    if shutdown.is_answer(&value) {
                        shutdown.ack();
                    } else {
                        notify(LspMessage { server: generation, event: Event::Message(value) });
                    }
                }
                Ok(None) => break,
                Err(e) => break 'read format!("protocol error: {e}"),
            }
        }
    };
    notify(LspMessage { server: generation, event: Event::Exited(reason) });
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod settings_tests {
    use super::settings_section;
    use serde_json::json;

    #[test]
    fn serves_requested_sections() {
        let s = json!({"rust-analyzer": {"cargo": {"features": ["full"]}, "check": {"command": "clippy"}}});
        assert_eq!(settings_section(&s, None), s);
        assert_eq!(settings_section(&s, Some("rust-analyzer.check")), json!({"command": "clippy"}));
        assert_eq!(settings_section(&s, Some("rust-analyzer.missing")), serde_json::Value::Null);
        assert_eq!(settings_section(&serde_json::Value::Null, Some("x")), serde_json::Value::Null);
    }
}

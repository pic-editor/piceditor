//! End-to-end tests against a fake language server written in Python.

use super::*;

const FAKE_SERVER: &str = r#"
import json, sys

def read():
    headers = {}
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            sys.exit(0)
        line = line.strip()
        if not line:
            break
        k, v = line.split(b":", 1)
        headers[k.strip().lower()] = v.strip()
    return json.loads(sys.stdin.buffer.read(int(headers[b"content-length"])))

def send(msg):
    msg["jsonrpc"] = "2.0"
    body = json.dumps(msg).encode()
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
    sys.stdout.buffer.flush()

def complain(text):
    send({"method": "window/showMessage", "params": {"type": 1, "message": text}})

def diagnostic(uri, message):
    send({"method": "textDocument/publishDiagnostics", "params": {"uri": uri, "diagnostics": [{
        "range": {"start": {"line": 0, "character": 4}, "end": {"line": 0, "character": 7}},
        "severity": 2, "source": "fake", "message": message}]}})

R = {"start": {"line": 0, "character": 3}, "end": {"line": 0, "character": 5}}
initialized = False
while True:
    m = read()
    method, mid = m.get("method"), m.get("id")
    if method is None:
        if mid == "cfg" and m.get("result") != [None]:
            complain("bad configuration answer")
        continue
    if method != "initialize" and method != "initialized" and not initialized and method != "exit":
        complain("got %s before initialized" % method)
    if method == "initialize":
        if m["params"]["capabilities"]["general"]["positionEncodings"] != ["utf-16"]:
            complain("bad encodings")
        send({"id": mid, "result": {"capabilities": {
            "textDocumentSync": {"openClose": True, "change": 2},
            "completionProvider": {}, "hoverProvider": True,
            "definitionProvider": True, "documentFormattingProvider": True}}})
    elif method == "initialized":
        initialized = True
        send({"id": "cfg", "method": "workspace/configuration", "params": {"items": [{}]}})
    elif method == "textDocument/didOpen":
        diagnostic(m["params"]["textDocument"]["uri"], "opened")
    elif method == "textDocument/didChange":
        p = m["params"]
        diagnostic(p["textDocument"]["uri"], json.dumps({"version": p["textDocument"]["version"], "changes": p["contentChanges"]}))
    elif method == "textDocument/completion":
        send({"id": mid, "result": {"isIncomplete": False, "items": [
            {"label": "println!", "kind": 3, "insertTextFormat": 2, "insertText": "println!(\"${1:fmt}\")$0", "sortText": "b"},
            {"label": "print", "textEdit": {"range": R, "newText": "print"}, "sortText": "a"}]}})
    elif method == "textDocument/hover":
        pos = m["params"]["position"]
        send({"id": mid, "result": {"contents": {"kind": "markdown",
            "value": "```rust\nfn main()\n```\nat %d:%d" % (pos["line"], pos["character"])}}})
    elif method == "textDocument/definition":
        send({"id": mid, "result": [{"uri": m["params"]["textDocument"]["uri"], "range": R}]})
    elif method == "textDocument/formatting":
        send({"id": mid, "result": [{"range": R, "newText": " " * m["params"]["options"]["tabSize"]}]})
    elif method == "shutdown":
        send({"id": mid, "result": None})
    elif method == "exit":
        sys.exit(0)
    elif mid is not None:
        send({"id": mid, "error": {"code": -32601, "message": "unknown " + method}})
"#;

struct Fixture {
    lsp: LspManager,
    rx: Receiver<LspMessage>,
    dir: tempfile::TempDir,
}

fn fixture(script: &str) -> Option<Fixture> {
    let Some(python) = config::search_path("python3") else {
        eprintln!("python3 not found; skipping");
        return None;
    };
    let dir = tempfile::tempdir().unwrap();
    let script_path = dir.path().join("fake_server.py");
    std::fs::write(&script_path, script).unwrap();
    let config = ServerConfig {
        command: python.to_string_lossy().into_owned(),
        args: vec!["-I".into(), script_path.to_string_lossy().into_owned()],
        languages: vec![],
        enabled: true,
        settings: Value::Null,
        init_options: Value::Null,
    };
    let (tx, rx) = mpsc::channel();
    let notify: Arc<dyn Fn(LspMessage) + Send + Sync> = Arc::new(move |m: LspMessage| {
        let _ = tx.send(m);
    });
    let lsp = LspManager::new(HashMap::from([("rust".to_string(), config)]), dir.path().to_path_buf(), notify);
    lsp.wait_for_lookup();
    Some(Fixture { lsp, rx, dir })
}

/// Handles server messages until `done` holds for the updates received so far.
fn pump(f: &mut Fixture, mut done: impl FnMut(&[LspUpdate]) -> bool) -> Vec<LspUpdate> {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut all = Vec::new();
    while !done(&all) {
        let left = deadline.saturating_duration_since(Instant::now());
        match f.rx.recv_timeout(left) {
            Ok(msg) => all.extend(f.lsp.handle(msg)),
            Err(_) => panic!("timed out; got {all:?}"),
        }
    }
    all
}

fn no_errors(updates: &[LspUpdate]) {
    for u in updates {
        assert!(!matches!(u, LspUpdate::Error(_)), "unexpected {u:?}");
    }
}

fn last_diagnostic_message(updates: &[LspUpdate]) -> Option<String> {
    updates.iter().rev().find_map(|u| match u {
        LspUpdate::Diagnostics { diagnostics, .. } => Some(diagnostics[0].message.clone()),
        _ => None,
    })
}

fn pos(line: u32, character: u32) -> Position {
    Position { line, character }
}

#[test]
fn talks_to_a_fake_server() {
    let Some(mut f) = fixture(FAKE_SERVER) else { return };
    let path = f.dir.path().join("main.rs");
    let mut doc = Document::from_bytes(Some(path.clone()), "fn héllo() {}\n".as_bytes().to_vec());
    assert_eq!(f.lsp.status(Language::Rust), ServerStatus::Idle);
    assert_eq!(f.lsp.status(Language::Go), ServerStatus::NotConfigured);

    f.lsp.did_open(&path, Language::Rust, &doc);
    assert_eq!(f.lsp.status(Language::Rust), ServerStatus::Starting);
    // Sent before `initialize` is answered: must be queued.
    let completion = f.lsp.completion(&path, &doc, 5).unwrap();

    let updates = pump(&mut f, |u| u.iter().any(|u| matches!(u, LspUpdate::Completion { .. })));
    no_errors(&updates);
    assert_eq!(updates[0], LspUpdate::StatusChanged);
    assert_eq!(f.lsp.status(Language::Rust), ServerStatus::Ready);
    let range = Range { start: pos(0, 4), end: pos(0, 7) };
    assert!(updates.contains(&LspUpdate::Diagnostics {
        path: path.clone(),
        diagnostics: vec![Diagnostic {
            range,
            severity: Severity::Warning,
            message: "opened".into(),
            source: Some("fake".into()),
            code: None,
        }],
    }));
    let Some(LspUpdate::Completion { request, path: p, items }) = updates.last() else { panic!() };
    assert_eq!((*request, p), (completion, &path));
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].label, "print");
    assert_eq!(items[0].range, Some(Range { start: pos(0, 3), end: pos(0, 5) }));
    assert_eq!(items[1].insert_text, "println!(\"fmt\")");
    assert_eq!(items[1].range, None);

    // A single edit goes out incrementally, in UTF-16 columns: "fn hé|llo".
    doc.insert(6, "ñ".as_bytes(), 0);
    let changes = doc.take_changes();
    f.lsp.did_change(&path, &doc, &changes);
    let updates = pump(&mut f, |u| last_diagnostic_message(u).is_some());
    no_errors(&updates);
    let echoed: Value = serde_json::from_str(&last_diagnostic_message(&updates).unwrap()).unwrap();
    assert_eq!(
        echoed,
        json!({"version": doc.version, "changes": [
            {"range": {"start": {"line": 0, "character": 5}, "end": {"line": 0, "character": 5}}, "text": "ñ"}]})
    );

    // Several edits in one batch go out as full text.
    doc.insert(0, b"// x\n", 0);
    doc.delete(0..3, 0);
    let changes = doc.take_changes();
    assert_eq!(changes.len(), 2);
    f.lsp.did_change(&path, &doc, &changes);
    let updates = pump(&mut f, |u| last_diagnostic_message(u).is_some());
    let echoed: Value = serde_json::from_str(&last_diagnostic_message(&updates).unwrap()).unwrap();
    assert_eq!(echoed, json!({"version": doc.version, "changes": [{"text": "x\nfn héñllo() {}\n"}]}));

    // Hover at the "ñ" (line 1, byte 6 -> UTF-16 column 5).
    let hover = f.lsp.hover(&path, &doc, doc.line_start(1) + 6).unwrap();
    let definition = f.lsp.definition(&path, &doc, 0).unwrap();
    let formatting = f.lsp.formatting(&path, &doc, 4, true).unwrap();
    let updates = pump(&mut f, |u| u.iter().any(|u| matches!(u, LspUpdate::Formatting { .. })));
    no_errors(&updates);
    assert!(updates.contains(&LspUpdate::Hover { request: hover, text: "fn main()\nat 1:5".into() }));
    let r = Range { start: pos(0, 3), end: pos(0, 5) };
    assert!(updates.contains(&LspUpdate::Definition { request: definition, locations: vec![(path.clone(), r)] }));
    assert!(updates.contains(&LspUpdate::Formatting {
        request: formatting,
        path: path.clone(),
        edits: vec![TextEdit { range: r, new_text: "    ".into() }],
    }));

    f.lsp.did_save(&path, &doc);
    f.lsp.did_close(&path);
    assert!(f.lsp.hover(&path, &doc, 0).is_none());
    let started = Instant::now();
    f.lsp.shutdown();
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(f.lsp.status(Language::Rust), ServerStatus::Idle);
}

#[test]
fn crashing_server_is_marked_failed() {
    let Some(mut f) = fixture("import sys\nsys.stdin.buffer.read(10)\nsys.exit(3)\n") else { return };
    let path = f.dir.path().join("main.rs");
    let doc = Document::from_bytes(Some(path.clone()), b"fn main() {}\n".to_vec());
    f.lsp.did_open(&path, Language::Rust, &doc);
    // A crash reports StatusChanged plus one Error (the PATH lookup also sends
    // StatusChanged, so wait for the Error).
    let updates = pump(&mut f, |u| u.iter().any(|x| matches!(x, LspUpdate::Error(_))));
    assert!(matches!(f.lsp.status(Language::Rust), ServerStatus::Failed(_)), "{updates:?}");
    // Nothing is sent to a dead server, and it isn't restarted.
    assert!(f.lsp.completion(&path, &doc, 0).is_none());
    f.lsp.did_close(&path);
    f.lsp.did_open(&path, Language::Rust, &doc);
    assert!(matches!(f.lsp.status(Language::Rust), ServerStatus::Failed(_)));
}

#[test]
fn missing_server_is_not_installed() {
    let (tx, _rx) = mpsc::channel();
    let notify: Arc<dyn Fn(LspMessage) + Send + Sync> = Arc::new(move |m: LspMessage| {
        let _ = tx.send(m);
    });
    let mut servers = HashMap::new();
    servers.insert(
        "rust".into(),
        ServerConfig {
            command: "/no/such/pic-editor-server".into(),
            args: vec![],
            languages: vec![],
            enabled: true,
            settings: Value::Null,
            init_options: Value::Null,
        },
    );
    servers.insert(
        "go".into(),
        ServerConfig {
            command: "/usr/bin/gopls".into(),
            args: vec![],
            languages: vec![],
            enabled: false,
            settings: Value::Null,
            init_options: Value::Null,
        },
    );
    let mut lsp = LspManager::new(servers, std::env::temp_dir(), notify);
    lsp.wait_for_lookup();
    let path = std::env::temp_dir().join("x.rs");
    let doc = Document::from_bytes(Some(path.clone()), b"fn main() {}\n".to_vec());
    assert_eq!(lsp.status(Language::Rust), ServerStatus::NotInstalled);
    lsp.did_open(&path, Language::Rust, &doc);
    assert_eq!(lsp.status(Language::Rust), ServerStatus::NotInstalled);
    assert!(lsp.completion(&path, &doc, 0).is_none());
    assert_eq!(lsp.status(Language::Go), ServerStatus::NotConfigured);
    assert_eq!(lsp.status(Language::Sql), ServerStatus::NotConfigured);
}

/// Run with `cargo test -- --ignored rust_analyzer` when rust-analyzer is installed.
#[test]
#[ignore]
fn rust_analyzer_smoke() {
    let Some(ra) = config::search_path("rust-analyzer") else {
        eprintln!("rust-analyzer not found; skipping");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("Cargo.toml"), "[package]\nname = \"smoke\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").unwrap();
    std::fs::create_dir(dir.path().join("src")).unwrap();
    let path = dir.path().join("src/main.rs");
    let text = "fn main() {\n    let x: i32 = \"no\";\n}\n";
    std::fs::write(&path, text).unwrap();
    let (tx, rx) = mpsc::channel();
    let notify: Arc<dyn Fn(LspMessage) + Send + Sync> = Arc::new(move |m: LspMessage| {
        let _ = tx.send(m);
    });
    let servers = HashMap::from([(
        "rust".to_string(),
        ServerConfig {
            command: ra.to_string_lossy().into_owned(),
            args: vec![],
            languages: vec![],
            enabled: true,
            settings: Value::Null,
            init_options: Value::Null,
        },
    )]);
    let lsp = LspManager::new(servers, dir.path().to_path_buf(), notify);
    lsp.wait_for_lookup();
    let mut f = Fixture { lsp, rx, dir };
    let doc = Document::from_bytes(Some(path.clone()), text.as_bytes().to_vec());
    f.lsp.did_open(&path, Language::Rust, &doc);
    pump(&mut f, |u| u.contains(&LspUpdate::StatusChanged));
    assert_eq!(f.lsp.status(Language::Rust), ServerStatus::Ready);
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut got_diagnostic = false;
    while Instant::now() < deadline && !got_diagnostic {
        if let Ok(msg) = f.rx.recv_timeout(Duration::from_secs(1)) {
            for u in f.lsp.handle(msg) {
                if let LspUpdate::Diagnostics { path: p, diagnostics } = u {
                    got_diagnostic = p == path && diagnostics.iter().any(|d| d.severity == Severity::Error);
                }
            }
        }
    }
    assert!(got_diagnostic, "no type error reported");
    let hover = f.lsp.hover(&path, &doc, text.find("main").unwrap()).unwrap();
    let updates = pump(&mut f, |u| u.iter().any(|u| matches!(u, LspUpdate::Hover { request, .. } if *request == hover)));
    let text = updates.iter().find_map(|u| match u {
        LspUpdate::Hover { text, .. } => Some(text.clone()),
        _ => None,
    });
    assert!(text.unwrap().contains("fn main"));
    f.lsp.shutdown();
}

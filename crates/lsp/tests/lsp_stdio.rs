// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/ubel_stratum_lsp.md, section "tests/lsp_stdio.rs"
// ============================================================================
// crates/lsp/tests/lsp_stdio.rs
//! End-to-end test: spawn `ubel-lsp`, speak JSON-RPC over stdio, and check
//! the diagnostics that come back for a document with a type error.
//!
//! Plain `std` plus `serde_json`, no LSP client library, so the wire format
//! the editor sees is what is being asserted.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};
use tower_lsp::lsp_types::Url;

struct Server {
    child: Child,
    stdin: Option<ChildStdin>,
    out:   BufReader<ChildStdout>,
}

impl Server {
    fn start() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_ubel-lsp"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn ubel-lsp");
        let stdin = child.stdin.take().unwrap();
        let out   = BufReader::new(child.stdout.take().unwrap());
        Server { child, stdin: Some(stdin), out }
    }

    fn send(&mut self, msg: Value) {
        let body = msg.to_string();
        let stdin = self.stdin.as_mut().expect("stdin still open");
        write!(stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
        stdin.flush().unwrap();
    }

    /// Close the server's stdin, as a client does when it is done. tower-lsp
    /// keeps serving after the `exit` notification until the next message or
    /// EOF, so the process ends when the pipe closes.
    fn close_stdin(&mut self) {
        self.stdin.take();
    }

    fn read(&mut self) -> Value {
        let mut len = 0usize;
        loop {
            let mut line = String::new();
            self.out.read_line(&mut line).expect("read header");
            let line = line.trim();
            if line.is_empty() { break; }
            if let Some(v) = line.strip_prefix("Content-Length:") {
                len = v.trim().parse().unwrap();
            }
        }
        let mut buf = vec![0u8; len];
        self.out.read_exact(&mut buf).expect("read body");
        serde_json::from_slice(&buf).unwrap()
    }

    /// Read messages until one has `method`, skipping the rest.
    fn read_until_method(&mut self, method: &str) -> Value {
        loop {
            let m = self.read();
            if m["method"] == method { return m; }
        }
    }

    /// Read until the response to request `id`.
    fn read_response(&mut self, id: u64) -> Value {
        loop {
            let m = self.read();
            if m["id"] == id && m.get("method").is_none() { return m; }
        }
    }
}

/// Run `f` against a fresh server, killing it if the test hangs.
fn with_server(f: impl FnOnce(&mut Server)) {
    with_folder_server(None, f)
}

/// [`with_server`], with `folder` open in the editor.
fn with_folder_server(folder: Option<&Url>, f: impl FnOnce(&mut Server)) {
    let mut server = Server::start();
    let pid = server.child.id();
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let watchdog = thread::spawn(move || {
        if done_rx.recv_timeout(Duration::from_secs(30)).is_err() {
            let _ = Command::new("kill").arg("-9").arg(pid.to_string()).status();
        }
    });

    let mut params = json!({"capabilities":{}});
    if let Some(folder) = folder {
        params["workspaceFolders"] = json!([{"uri": folder.as_str(), "name": "project"}]);
    }
    server.send(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":params}));
    let init = server.read_response(1);
    assert_eq!(init["result"]["serverInfo"]["name"], "ubel-lsp");
    server.send(json!({"jsonrpc":"2.0","method":"initialized","params":{}}));

    f(&mut server);

    server.send(json!({"jsonrpc":"2.0","id":99,"method":"shutdown"}));
    server.read_response(99);
    server.send(json!({"jsonrpc":"2.0","method":"exit"}));
    server.close_stdin();
    let status = server.child.wait().expect("wait for ubel-lsp");
    assert!(status.success(), "ubel-lsp should exit cleanly after shutdown, exit and EOF");
    let _ = done_tx.send(());
    let _ = watchdog.join();
}

fn open(server: &mut Server, uri: &str, version: i32, text: &str) {
    server.send(json!({
        "jsonrpc":"2.0","method":"textDocument/didOpen",
        "params":{"textDocument":{"uri":uri,"languageId":"ubel","version":version,"text":text}}
    }));
}

const URI: &str = "file:///project/main.ubl";

#[test]
fn advertises_full_sync_only() {
    let mut server = Server::start();
    server.send(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}));
    let init = server.read_response(1);
    assert_eq!(init["result"]["capabilities"]["textDocumentSync"], 1);
    assert!(init["result"]["capabilities"]["hoverProvider"].is_null());
    let _ = server.child.kill();
}

#[test]
fn a_type_error_is_published_with_code_and_position() {
    with_server(|s| {
        open(s, URI, 1, "fn main() void {\n    let x: int = \"a\"\n}\n");
        let m = s.read_until_method("textDocument/publishDiagnostics");
        assert_eq!(m["params"]["uri"], URI);
        let d = &m["params"]["diagnostics"][0];
        assert_eq!(d["code"], "TYPE-101");
        assert_eq!(d["source"], "ubel");
        assert_eq!(d["range"]["start"]["line"], 1, "the bad initializer is on the second line");
    });
}

#[test]
fn a_clean_document_publishes_an_empty_list() {
    with_server(|s| {
        open(s, URI, 1, "fn main() void { println(\"hi\") }\n");
        let m = s.read_until_method("textDocument/publishDiagnostics");
        assert_eq!(m["params"]["diagnostics"].as_array().unwrap().len(), 0);
    });
}

#[test]
fn an_edit_that_fixes_the_error_clears_it() {
    with_server(|s| {
        open(s, URI, 1, "fn main() void { let x: int = \"a\" }\n");
        let first = s.read_until_method("textDocument/publishDiagnostics");
        assert_eq!(first["params"]["diagnostics"].as_array().unwrap().len(), 1);

        s.send(json!({
            "jsonrpc":"2.0","method":"textDocument/didChange",
            "params":{
                "textDocument":{"uri":URI,"version":2},
                "contentChanges":[{"text":"fn main() void { let x: int = 1 }\n"}]
            }
        }));
        let second = s.read_until_method("textDocument/publishDiagnostics");
        assert_eq!(second["params"]["version"], 2);
        assert_eq!(second["params"]["diagnostics"].as_array().unwrap().len(), 0);
    });
}

#[test]
fn closing_a_document_clears_its_diagnostics() {
    with_server(|s| {
        open(s, URI, 1, "fn main() void { let x: int = \"a\" }\n");
        s.read_until_method("textDocument/publishDiagnostics");

        s.send(json!({
            "jsonrpc":"2.0","method":"textDocument/didClose",
            "params":{"textDocument":{"uri":URI}}
        }));
        let m = s.read_until_method("textDocument/publishDiagnostics");
        assert_eq!(m["params"]["diagnostics"].as_array().unwrap().len(), 0);
    });
}

#[test]
fn an_unchanged_file_is_not_published_again() {
    let project = Project::new("quiet", &[("main.ubl", MAIN), ("game/physics.ubl", PHYSICS)]);
    with_folder_server(Some(&project.folder()), |s| {
        let physics = project.uri("game/physics.ubl");
        let main = project.uri("main.ubl");
        open(s, main.as_str(), 1, MAIN);
        publications(s, 1);
        open(s, physics.as_str(), 1, PHYSICS);
        publications(s, 1);

        // Two edits to one file that change nothing about the other: the next
        // two publications are both for the edited file.
        for version in [2, 3] {
            change(s, physics.as_str(), version, PHYSICS);
            let m = s.read_until_method("textDocument/publishDiagnostics");
            assert_eq!(m["params"]["uri"], physics.as_str());
            assert_eq!(m["params"]["version"], version);
        }
    });
}

#[test]
fn opening_a_document_is_always_answered() {
    with_server(|s| {
        let text = "fn main() void { }\n";
        for _ in 0..2 {
            open(s, URI, 1, text);
            let m = s.read_until_method("textDocument/publishDiagnostics");
            assert_eq!(m["params"]["version"], 1);
        }
    });
}

/// A project on disk, removed when dropped.
struct Project(PathBuf);

impl Project {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let root = std::env::temp_dir().join(format!("ubel-lsp-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (path, text) in files {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        Project(root)
    }

    fn folder(&self) -> Url {
        Url::from_file_path(&self.0).unwrap()
    }

    fn uri(&self, path: &str) -> Url {
        Url::from_file_path(self.0.join(path)).unwrap()
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn change(server: &mut Server, uri: &str, version: i32, text: &str) {
    server.send(json!({
        "jsonrpc":"2.0","method":"textDocument/didChange",
        "params":{"textDocument":{"uri":uri,"version":version},"contentChanges":[{"text":text}]}
    }));
}

fn close(server: &mut Server, uri: &str) {
    server.send(json!({
        "jsonrpc":"2.0","method":"textDocument/didClose",
        "params":{"textDocument":{"uri":uri}}
    }));
}

/// The next `n` publications, keyed by URI. The order across files is not
/// part of what is asserted.
fn publications(server: &mut Server, n: usize) -> std::collections::BTreeMap<String, Value> {
    (0..n)
        .map(|_| {
            let m = server.read_until_method("textDocument/publishDiagnostics");
            (m["params"]["uri"].as_str().unwrap().to_string(), m["params"].clone())
        })
        .collect()
}

fn codes(publication: &Value) -> Vec<&str> {
    publication["diagnostics"].as_array().unwrap().iter().map(|d| d["code"].as_str().unwrap()).collect()
}

const MAIN: &str = "summon game.physics\nfn main() void { let n: int = physics.step() }\n";
const PHYSICS: &str = "package game.physics\npub fn step() int { return 1 }\n";

#[test]
fn a_module_on_disk_is_checked_with_its_program() {
    let project = Project::new("disk", &[("main.ubl", MAIN), ("game/physics.ubl", PHYSICS)]);
    with_folder_server(Some(&project.folder()), |s| {
        let physics = project.uri("game/physics.ubl");
        let main = project.uri("main.ubl");

        // Clean: only the open file is told so.
        open(s, physics.as_str(), 1, PHYSICS);
        let first = publications(s, 1);
        assert_eq!(codes(&first[physics.as_str()]), Vec::<&str>::new());

        // The unsaved edit breaks `main.ubl`, which is not open.
        change(s, physics.as_str(), 2, "package game.physics\npub fn step() string { return \"x\" }\n");
        let broken = publications(s, 2);
        assert_eq!(codes(&broken[main.as_str()]), vec!["TYPE-101"]);
        assert!(broken[main.as_str()]["version"].is_null());
        assert_eq!(broken[physics.as_str()]["version"], 2);
        assert_eq!(codes(&broken[physics.as_str()]), Vec::<&str>::new());

        // Putting it back clears `main.ubl`.
        change(s, physics.as_str(), 3, PHYSICS);
        let fixed = publications(s, 2);
        assert_eq!(codes(&fixed[main.as_str()]), Vec::<&str>::new());
        assert_eq!(fixed[physics.as_str()]["version"], 3);
    });
}

#[test]
fn closing_the_last_open_file_clears_the_whole_program() {
    let broken = "summon game.physics\nfn main() void { let s: string = physics.step() }\n";
    let project = Project::new("close", &[("main.ubl", broken), ("game/physics.ubl", PHYSICS)]);
    with_folder_server(Some(&project.folder()), |s| {
        let physics = project.uri("game/physics.ubl");
        let main = project.uri("main.ubl");

        open(s, physics.as_str(), 1, PHYSICS);
        let first = publications(s, 2);
        assert_eq!(codes(&first[main.as_str()]), vec!["TYPE-101"]);

        close(s, physics.as_str());
        let after = publications(s, 2);
        assert_eq!(codes(&after[main.as_str()]), Vec::<&str>::new());
        assert_eq!(codes(&after[physics.as_str()]), Vec::<&str>::new());
    });
}

#[test]
fn an_open_buffer_wins_over_the_file_on_disk() {
    let on_disk = "package game.physics\npub fn step() string { return \"stale\" }\n";
    let project = Project::new("buffer", &[("main.ubl", MAIN), ("game/physics.ubl", on_disk)]);
    with_folder_server(Some(&project.folder()), |s| {
        let physics = project.uri("game/physics.ubl");
        let main = project.uri("main.ubl");

        // With only `main.ubl` open, the disk text is what there is.
        open(s, main.as_str(), 1, MAIN);
        let first = publications(s, 1);
        assert_eq!(codes(&first[main.as_str()]), vec!["TYPE-101"]);

        open(s, physics.as_str(), 1, PHYSICS);
        let second = publications(s, 2);
        assert_eq!(codes(&second[main.as_str()]), Vec::<&str>::new());
        assert_eq!(codes(&second[physics.as_str()]), Vec::<&str>::new());

        // Closing the buffer goes back to the disk.
        close(s, physics.as_str());
        let third = publications(s, 2);
        assert_eq!(codes(&third[main.as_str()]), vec!["TYPE-101"]);
    });
}

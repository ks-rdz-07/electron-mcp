//! End to end: the Rust binary drives the fixture Electron app
//! (`test/fixtures/minimal-electron-app`) through every stage 2 runtime tool.
//!
//! Needs the Electron binary (`npm ci && node node_modules/electron/install.js`
//! at the repo root). Without it the test is skipped, unless `REQUIRE_E2E` is
//! set (CI sets it), in which case it fails. On Linux run it under a display
//! (`xvfb-run -a cargo test --test e2e`).

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

struct Client {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl Client {
    fn spawn() -> Client {
        let mut child = Command::new(env!("CARGO_BIN_EXE_electronjs-desktop-mcp-tool"))
            .env("ELECTRON_MCP_NO_SANDBOX", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut c = Client {
            child,
            stdin,
            stdout,
            next_id: 1,
        };
        c.request(
            "initialize",
            json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "e2e", "version": "0" } }),
        );
        writeln!(
            c.stdin,
            "{}",
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })
        )
        .unwrap();
        c
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        writeln!(self.stdin, "{msg}").unwrap();
        self.stdin.flush().unwrap();
        loop {
            let mut line = String::new();
            assert!(
                self.stdout.read_line(&mut line).unwrap() > 0,
                "server closed stdout"
            );
            let msg: Value = serde_json::from_str(&line).unwrap();
            if msg["id"] == id {
                return msg;
            }
        }
    }

    /// Call a tool, require success, and return the parsed JSON text (or the
    /// raw result for non-JSON output).
    fn call(&mut self, name: &str, args: &Value) -> Value {
        eprintln!("e2e: {name} {args}");
        let t = std::time::Instant::now();
        let resp = self.request("tools/call", json!({ "name": name, "arguments": args }));
        eprintln!("e2e: {name} took {}ms", t.elapsed().as_millis());
        resp
    }

    fn ok(&mut self, name: &str, args: Value) -> Value {
        let resp = self.call(name, &args);
        let result = &resp["result"];
        let content = result["content"]
            .as_array()
            .unwrap_or_else(|| panic!("{name}: {resp}"));
        let text = content.last().unwrap()["text"].as_str().unwrap_or("");
        assert_ne!(result["isError"], true, "{name} {args} failed: {text}");
        serde_json::from_str(text).unwrap_or_else(|_| result.clone())
    }

    fn err(&mut self, name: &str, args: Value) -> String {
        let resp = self.call(name, &args);
        assert_eq!(
            resp["result"]["isError"], true,
            "{name} should fail: {resp}"
        );
        resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn electron_ready(root: &std::path::Path) -> bool {
    let pkg = root.join("node_modules").join("electron");
    std::fs::read_to_string(pkg.join("path.txt"))
        .is_ok_and(|p| pkg.join("dist").join(p.trim()).is_file())
}

#[test]
fn drives_the_fixture_app() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    if !electron_ready(&root) {
        let why = "e2e needs the Electron binary (npm ci && node node_modules/electron/install.js)";
        assert!(std::env::var_os("REQUIRE_E2E").is_none(), "{why}");
        eprintln!("skipping: {why}");
        return;
    }
    let fixture = root
        .join("test")
        .join("fixtures")
        .join("minimal-electron-app");
    let out_dir = std::env::temp_dir().join(format!("emcp-rust-e2e-{}", std::process::id()));
    let mut c = Client::spawn();

    let started = c.ok("start_app", json!({ "appPath": fixture }));
    let pid = started["id"].as_str().unwrap().to_string();
    assert_eq!(started["status"], "running");
    assert!(started["debugPort"].as_u64().is_some());

    let apps = c.ok("list_apps", json!({}));
    assert_eq!(apps["processes"][0]["id"], pid.as_str());

    c.ok("wait_for", json!({ "selector": "#go", "timeoutMs": 20000 }));
    let targets = c.ok("list_targets", json!({}));
    assert!(
        targets["targets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["role"] == "page")
    );

    let info = c.ok("page_info", json!({}));
    assert_eq!(info["title"], "Minimal Electron Fixture");
    assert_eq!(info["readyState"], "complete");

    let ev = c.ok(
        "evaluate",
        json!({ "expression": "window.__FIXTURE__.name" }),
    );
    assert_eq!(ev["result"]["result"]["value"], "minimal-electron-app");

    let dom = c.ok("get_dom", json!({ "selector": "#heading" }));
    assert!(dom["html"].as_str().unwrap().contains("Hello from fixture"));
    let missing = c.err("get_dom", json!({ "selector": "#nope" }));
    assert_eq!(missing, "No element matched selector: #nope");

    let q = c.ok("query_selector", json!({ "selector": "button" }));
    assert_eq!(q["result"]["count"], 1);
    assert_eq!(q["result"]["nodes"][0]["id"], "go");

    c.ok(
        "type_text",
        json!({ "selector": "#name", "text": "rust", "clear": true }),
    );
    let clicked = c.ok("click", json!({ "selector": "#go" }));
    assert_eq!(clicked["selector"], "#go");
    c.ok("wait_for", json!({ "text": "clicked:rust", "consoleIncludes": "fixture-clicked:rust", "timeoutMs": 10000 }));

    let keys = c.ok(
        "press_key",
        json!({ "key": "a", "selector": "#name", "repeat": 2 }),
    );
    assert_eq!(keys["repeat"], 2);
    let value = c.ok(
        "evaluate",
        json!({ "expression": "document.getElementById('name').value" }),
    );
    assert_eq!(value["result"]["result"]["value"], "rustaa");

    let gone = c.ok("wait_for", json!({ "hidden": "#nope", "timeoutMs": 2000 }));
    assert_eq!(gone["matched"], "hidden:#nope");
    let timeout = c.err("wait_for", json!({ "selector": "#nope", "timeoutMs": 300 }));
    assert!(
        timeout.starts_with("wait_for timed out after 300ms"),
        "{timeout}"
    );

    let console = c.ok("get_console_messages", json!({ "level": "warning" }));
    assert!(
        console["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["text"] == "fixture-console-warn"),
        "{console}"
    );

    let shot = c.ok("screenshot", json!({}));
    assert_eq!(shot["mimeType"], "image/png");
    assert!(shot["bytesBase64"].as_u64().unwrap() > 100);
    let clipped = c.ok("screenshot", json!({ "selector": "#go" }));
    assert_eq!(clipped["clip"]["selector"], "#go");

    let file = out_dir.join("shot.png");
    let saved = c.ok("save_screenshot", json!({ "path": file }));
    assert!(saved["bytes"].as_u64().unwrap() > 100);
    assert!(std::fs::read(&file).unwrap().starts_with(b"\x89PNG"));
    let blocked = c.err(
        "save_screenshot",
        json!({ "path": dirs_home().join(".ssh").join("x.png") }),
    );
    assert!(
        blocked.starts_with("Refusing to write to sensitive location"),
        "{blocked}"
    );

    let reloaded = c.ok("reload", json!({}));
    assert!(!reloaded["reloaded"].as_array().unwrap().is_empty());
    c.ok("wait_for", json!({ "selector": "#go", "timeoutMs": 20000 }));

    let nav = c.ok(
        "navigate",
        json!({ "url": "data:text/html,<title>nav-ok</title><p>x</p>" }),
    );
    assert_eq!(nav["title"], "nav-ok");

    let diag = c.ok("diagnose", json!({ "processId": pid }));
    assert_eq!(diag["processes"][0]["debugPortReachable"], true);

    // A second session over the same port is the existing one.
    let port = started["debugPort"].as_u64().unwrap();
    let attached = c.ok("attach", json!({ "debugPort": port }));
    assert_eq!(attached["id"], pid.as_str());
    let found = c.ok(
        "discover_apps",
        json!({ "startPort": port, "endPort": port }),
    );
    assert_eq!(found["found"][0]["port"], port);

    let stopped = c.ok("stop_app", json!({ "processId": pid }));
    assert_eq!(stopped["status"], "stopped");
    let after = c.ok("list_apps", json!({}));
    assert_eq!(after["processes"], json!([]));
    let _ = std::fs::remove_dir_all(&out_dir);
}

fn dirs_home() -> PathBuf {
    PathBuf::from(std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap())
}

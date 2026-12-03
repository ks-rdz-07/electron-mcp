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
        // After a failed assertion the app is still up: stop it, or it outlives the server.
        if std::thread::panicking() {
            let apps = self.request(
                "tools/call",
                json!({ "name": "list_apps", "arguments": {} }),
            );
            let text = apps["result"]["content"][0]["text"]
                .as_str()
                .unwrap_or("{}");
            let list: Value = serde_json::from_str(text).unwrap_or_default();
            for p in list["processes"].as_array().into_iter().flatten() {
                let args = json!({ "processId": p["id"] });
                self.request(
                    "tools/call",
                    json!({ "name": "stop_app", "arguments": args }),
                );
            }
        }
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
    // SAFETY: set before the server starts so it inherits it; no other thread reads it.
    unsafe { std::env::set_var("ELECTRON_MCP_E2E_SECRET", "e2e-pw-42") };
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

    stage3(&mut c, &pid);
    stage4(&mut c, &out_dir, &fixture);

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

/// Network and profile tools on the fixture page; files go to `out_dir`.
fn stage4(c: &mut Client, out_dir: &std::path::Path, fixture: &std::path::Path) {
    std::fs::create_dir_all(out_dir).unwrap();
    let fetch = |c: &mut Client, url: &str| {
        let expr =
            format!("fetch('{url}').then(r => 'ok:' + r.status).catch(e => 'err:' + e.message)");
        let v = c.ok("evaluate", json!({ "expression": expr }));
        v["result"]["result"]["value"]
            .as_str()
            .unwrap_or("")
            .to_string()
    };

    // Stub: fulfilled by the Fetch session, with custom headers.
    let stub = c.ok(
        "network_stub",
        json!({
            "urlPattern": "*stub.invalid/api*",
            "action": "fulfill",
            "status": 201,
            "body": "{\"stubbed\":true}",
            "contentType": "application/json",
            "headers": { "Access-Control-Allow-Origin": "*", "Access-Control-Expose-Headers": "x-e2e", "x-e2e": "yes" },
        }),
    );
    assert_eq!(stub["rule"]["status"], 201, "{stub}");
    assert_eq!(stub["ruleCount"], 1);
    let got = c.ok(
        "evaluate",
        json!({ "expression": "fetch('https://stub.invalid/api/1').then(async r => r.status + '|' + r.headers.get('x-e2e') + '|' + await r.text()).catch(e => 'err:' + e.message)" }),
    );
    assert_eq!(
        got["result"]["result"]["value"], "201|yes|{\"stubbed\":true}",
        "{got}"
    );
    c.ok(
        "wait_network_idle",
        json!({ "idleMs": 200, "timeoutMs": 5000 }),
    );

    let log = c.ok("get_network_log", json!({ "urlPattern": "stub.invalid" }));
    let entries = log["entries"].as_array().unwrap();
    let response = entries
        .iter()
        .find(|e| e["event"] == "response" && e["status"] == 201)
        .unwrap_or_else(|| panic!("no stubbed response in {log}"));
    let body = c.ok(
        "get_response_body",
        json!({ "requestId": response["requestId"] }),
    );
    assert_eq!(body["body"], "{\"stubbed\":true}", "{body}");
    let cleared = c.ok("clear_network_stubs", json!({}));
    assert_eq!(cleared["removed"], 1);

    // Block: the request fails in the browser and shows up as a failure.
    let blocked = c.ok("block_urls", json!({ "urls": ["*blocked.invalid*"] }));
    assert_eq!(blocked["urls"][0], "*blocked.invalid*");
    let r = fetch(c, "https://blocked.invalid/x");
    assert!(r.starts_with("err:"), "{r}");
    c.ok(
        "wait_network_idle",
        json!({ "idleMs": 200, "timeoutMs": 5000 }),
    );
    // `failed` entries carry no URL (as in Node), so match on the error text.
    // A blocked request logs a `failed` event (no URL, empty errorText, as in Node).
    let log = c.ok("get_network_log", json!({}));
    let entries = log["entries"].as_array().unwrap();
    let request = entries
        .iter()
        .find(|e| e["event"] == "request" && e["url"] == "https://blocked.invalid/x")
        .unwrap_or_else(|| panic!("no blocked request in {log}"));
    assert!(
        entries
            .iter()
            .any(|e| e["event"] == "failed" && e["requestId"] == request["requestId"]),
        "{log}"
    );
    c.ok("block_urls", json!({ "urls": [] }));
    let har = c.ok("export_har", json!({ "path": out_dir.join("net.har") }));
    assert!(
        har["artifactUri"]
            .as_str()
            .unwrap()
            .starts_with("electron://artifact/")
    );
    assert!(
        std::fs::read_to_string(out_dir.join("net.har"))
            .unwrap()
            .contains("\"version\": \"1.2\"")
    );

    let m = c.ok("get_performance_metrics", json!({}));
    assert!(m["metrics"]["Nodes"].as_f64().unwrap() > 0.0, "{m}");

    c.ok("start_coverage", json!({}));
    c.ok(
        "evaluate",
        json!({ "expression": "(function covered(){ return 1 })()" }),
    );
    let cov_file = out_dir.join("coverage.json");
    let cov = c.ok("stop_coverage", json!({ "path": cov_file }));
    assert!(
        cov["js"]["result"]
            .as_array()
            .is_some_and(|a| !a.is_empty()),
        "coverage result"
    );
    assert!(cov_file.exists());

    c.ok("start_cpu_profile", json!({}));
    c.ok(
        "evaluate",
        json!({ "expression": "let s = 0; for (let i = 0; i < 1e6; i++) s += i; s" }),
    );
    let cpu_file = out_dir.join("p.cpuprofile");
    let cpu = c.ok("stop_cpu_profile", json!({ "path": cpu_file }));
    assert!(cpu["bytes"].as_u64().unwrap() > 0);
    let profile: Value =
        serde_json::from_str(&std::fs::read_to_string(&cpu_file).unwrap()).unwrap();
    assert!(profile["nodes"].as_array().is_some_and(|n| !n.is_empty()));

    let heap_file = out_dir.join("h.heapsnapshot");
    let heap = c.ok("heap_snapshot", json!({ "path": heap_file }));
    assert!(heap["bytes"].as_u64().unwrap() > 1000, "{heap}");
    assert!(
        std::fs::read_to_string(&heap_file)
            .unwrap()
            .starts_with("{\"snapshot\"")
    );

    let base = out_dir.join("base.png");
    c.ok("save_screenshot", json!({ "path": base }));
    let diff = c.ok("diff_screenshot", json!({ "baselinePath": base }));
    assert!(diff["similarity"].as_f64().unwrap() > 0.0, "{diff}");
    assert_eq!(diff["baselineSha256"].as_str().unwrap().len(), 64);
    let same = c.ok(
        "diff_screenshot",
        json!({ "baselinePath": base, "currentPath": base }),
    );
    assert_eq!(same["identical"], true);

    let upload = out_dir.join("upload.txt");
    std::fs::write(&upload, "e2e upload").unwrap();
    c.ok("evaluate", json!({ "expression": "document.body.insertAdjacentHTML('beforeend', '<input type=\"file\" id=\"e2e-file\">'); 1" }));
    let set = c.ok(
        "set_file_input",
        json!({ "selector": "#e2e-file", "files": [upload] }),
    );
    assert_eq!(set["files"].as_array().unwrap().len(), 1);
    let name = c.ok(
        "evaluate",
        json!({ "expression": "document.getElementById('e2e-file').files[0].name" }),
    );
    assert_eq!(name["result"]["result"]["value"], "upload.txt");
    let refused = c.err(
        "set_file_input",
        json!({ "selector": "#e2e-file", "files": [dirs_home().join(".ssh").join("id_rsa")] }),
    );
    assert!(refused.starts_with("Refusing"), "{refused}");
    // Electron pages have no Page.printToPDF: print_pdf falls back to the main
    // process, which needs inspectMain. A second app keeps --inspect away from
    // the main one (with it, clipped screenshots time out on Windows).
    let second = c.ok(
        "start_app",
        json!({ "appPath": fixture, "inspectMain": true }),
    );
    let pdf_pid = second["id"].as_str().unwrap().to_string();
    c.ok(
        "wait_for",
        json!({ "processId": pdf_pid, "selector": "#go", "timeoutMs": 20000 }),
    );
    let pdf_file = out_dir.join("page.pdf");
    let pdf = c.ok(
        "print_pdf",
        json!({ "processId": pdf_pid, "path": pdf_file }),
    );
    assert!(pdf["bytes"].as_u64().unwrap() > 100);
    assert!(std::fs::read(&pdf_file).unwrap().starts_with(b"%PDF-"));

    c.ok("stop_app", json!({ "processId": pdf_pid }));
}

/// Accessibility refs, the remaining page tools and run_script, on the fixture page.
fn stage3(c: &mut Client, pid: &str) {
    let snap = c.ok("snapshot", json!({}));
    let nodes = snap["nodes"].as_array().unwrap();
    let find = |name: &str, role: &str| {
        nodes
            .iter()
            .find(|n| n["name"] == name && n["role"] == role)
            .unwrap_or_else(|| panic!("no {role} {name} in {snap}"))["ref"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let (go, name) = (find("Go", "button"), find("name", "textbox"));

    let typed = c.ok(
        "type_text",
        json!({ "ref": name, "text": "{{secret:ELECTRON_MCP_E2E_SECRET}}", "clear": true }),
    );
    assert_eq!(typed["typed"], "[REDACTED]");
    let v = c.ok("evaluate", json!({ "expression": "document.getElementById('name').value + '|' + document.getElementById('status').textContent" }));
    assert_eq!(
        v["result"]["result"]["value"], "e2e-pw-42|clicked:rust",
        "{v}"
    );
    let clicked = c.ok("click", json!({ "ref": go }));
    assert!(clicked["backendDOMNodeId"].as_i64().is_some(), "{clicked}");
    c.ok(
        "wait_for",
        json!({ "text": "clicked:e2e-pw-42", "timeoutMs": 10000 }),
    );
    let logs = c.ok("get_logs", json!({ "processId": pid }));
    assert!(!logs.to_string().contains("e2e-pw-42"));

    c.ok(
        "type_ax",
        json!({ "name": "name", "text": "ax", "clear": true }),
    );
    let ax = c.ok("click_ax", json!({ "name": "Go", "role": "button" }));
    assert_eq!(ax["role"], "button");
    c.ok(
        "wait_for",
        json!({ "text": "clicked:ax", "timeoutMs": 10000 }),
    );

    c.ok("hover", json!({ "selector": "#go" }));
    let hovered = c.ok(
        "evaluate",
        json!({ "expression": "window.__FIXTURE__.hovered === true" }),
    );
    assert_eq!(hovered["result"]["result"]["value"], true);
    let scrolled = c.ok("scroll", json!({ "selector": "#scroller", "deltaY": 100 }));
    assert_eq!(scrolled["deltaY"], 100);

    let picked = c.ok(
        "select_option",
        json!({ "selector": "#color", "label": "Blue" }),
    );
    assert_eq!(picked["value"], "blue");
    let filled = c.ok(
        "fill_form",
        json!({ "fields": { "#name": "filled" }, "waitIdle": false }),
    );
    assert_eq!(filled["filledCount"], 1);
    let v = c.ok(
        "evaluate",
        json!({ "expression": "document.getElementById('name').value" }),
    );
    assert_eq!(v["result"]["result"]["value"], "filled");

    let url = "http://localhost/";
    let set = c.ok(
        "set_cookie",
        json!({ "name": "c1", "value": "v1", "url": url }),
    );
    assert_eq!(set["success"], true);
    let got = c.ok("get_cookies", json!({ "urls": [url] }));
    assert!(
        got["cookies"]
            .as_array()
            .unwrap()
            .iter()
            .any(|k| k["name"] == "c1"),
        "{got}"
    );
    c.ok("delete_cookie", json!({ "name": "c1", "url": url }));
    let got = c.ok("get_cookies", json!({ "urls": [url] }));
    assert_eq!(got["cookies"], json!([]));
    let stored = c.ok(
        "set_storage",
        json!({ "entries": { "k": "v" }, "clear": true }),
    );
    assert_eq!(stored["keys"], json!(["k"]));
    let read = c.ok("get_storage", json!({}));
    assert_eq!(read["entries"], json!({ "k": "v" }));

    c.ok("handle_dialog", json!({ "action": "accept" }));
    c.ok(
        "evaluate",
        json!({ "expression": "setTimeout(() => alert('e2e-dialog'), 10); 1" }),
    );
    let mut seen = json!([]);
    for _ in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        let r = c.ok("handle_dialog", json!({ "action": "accept" }));
        if !r["seen"].as_array().unwrap().is_empty() {
            seen = r["seen"].clone();
            break;
        }
    }
    assert_eq!(seen[0]["message"], "e2e-dialog", "{seen}");
    let cleared = c.ok("handle_dialog", json!({ "clear": true }));
    assert_eq!(cleared["cleared"], true);

    let pass = c.ok(
        "assert_ui",
        json!({ "selector": "#go", "titleIncludes": "Minimal" }),
    );
    assert_eq!(pass["pass"], true, "{pass}");
    let fail = c.ok("assert_ui", json!({ "selector": "#nope" }));
    assert_eq!(fail["pass"], false);

    let report = c.ok(
        "run_script",
        json!({
            "script": [
                { "tool": "page_info", "assign": "info" },
                { "tool": "assert_ui", "args": { "titleIncludes": "{{vars.info.title}}" },
                  "expect": { "equals": { "path": "pass", "value": true } } },
                { "tool": "evaluate", "args": { "expression": "1 + 1" },
                  "if": "vars.info.readyState === 'complete'",
                  "expect": { "js": "result.result.result.value === 2" } },
                { "tool": "evaluate", "args": { "expression": "1" }, "if": "vars.info.title === 'other'" },
            ],
        }),
    );
    assert_eq!(report["success"], true, "{report}");
    assert_eq!(
        (
            report["passedSteps"].clone(),
            report["skippedSteps"].clone()
        ),
        (json!(3), json!(1))
    );

    let vision = c.ok("vision", json!({ "includeScreenshot": false }));
    assert_eq!(vision["page"]["title"], "Minimal Electron Fixture");
    let triage = c.ok("triage", json!({}));
    assert_eq!(triage["status"], "running");
}

fn dirs_home() -> PathBuf {
    PathBuf::from(std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap())
}

/// The main-process tools, prompts and resources (stage 5), in their own
/// server and app so they do not depend on the page tools' run.
#[test]
fn drives_the_main_process_tools() {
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
    let out_dir = std::env::temp_dir().join(format!("emcp-rust-e2e5-{}", std::process::id()));
    std::fs::create_dir_all(&out_dir).unwrap();
    // SAFETY: set before the server starts so it inherits it; the tests run one at a time.
    unsafe { std::env::set_var("ELECTRON_MCP_E2E_SECRET", "e2e-pw-42") };
    let mut c = Client::spawn();
    stage5(&mut c, &out_dir, &fixture);
    let _ = std::fs::remove_dir_all(&out_dir);
}

/// Main-process tools, prompts and resources on a second app started with
/// `inspectMain` (kept apart from the first so --inspect cannot disturb its screenshots).
fn stage5(c: &mut Client, out_dir: &std::path::Path, fixture: &std::path::Path) {
    let main = |c: &mut Client, expr: &str| -> Value {
        let v = c.ok("evaluate_main", json!({ "expression": expr }));
        v["result"]["result"]["value"].clone()
    };
    let started = c.ok(
        "start_app",
        json!({ "appPath": fixture, "inspectMain": true }),
    );
    let pid = started["id"].as_str().unwrap().to_string();
    c.ok(
        "wait_for",
        json!({ "processId": pid, "selector": "#go", "timeoutMs": 20000 }),
    );

    // A resolved secret is masked from here on in every output.
    c.ok(
        "type_text",
        json!({ "selector": "#name", "text": "{{secret:ELECTRON_MCP_E2E_SECRET}}", "clear": true }),
    );

    assert_eq!(main(c, "1 + 1"), 2);
    // The app must not inherit the server's secrets.
    assert_eq!(
        main(c, "typeof process.env.ELECTRON_MCP_E2E_SECRET"),
        "undefined"
    );

    let state = c.ok("main_state", json!({}));
    assert_eq!(
        state["main"]["app"]["name"], "minimal-electron-app",
        "{state}"
    );
    assert_eq!(state["main"]["windows"].as_array().unwrap().len(), 1);
    let topo = c.ok("webcontents_topology", json!({}));
    assert_eq!(topo["links"].as_array().unwrap().len(), 1, "{topo}");
    let health = c.ok("get_process_health", json!({}));
    assert_eq!(health["status"], "healthy", "{health}");
    assert_eq!(health["windows"][0]["responsive"], true);

    let audit = c.ok("electron_security_audit", json!({}));
    assert_eq!(audit["webContentsCount"], 1, "{audit}");
    assert!(audit["findings"].as_array().unwrap().len() >= 7);

    // IPC: tap, invoke, log, schema, fuzz.
    let tap = c.ok("ipc_tap", json!({}));
    assert_eq!(tap["ok"], true, "{tap}");
    let echoed = c.ok(
        "ipc_invoke",
        json!({ "channel": "fixture:echo", "args": ["hi", 2] }),
    );
    assert_eq!(echoed["result"], "hi", "{echoed}");
    let missing = c.err("ipc_invoke", json!({ "channel": "fixture:none" }));
    assert!(
        missing
            .starts_with("No IPC handle or event listener registered for channel \"fixture:none\""),
        "{missing}"
    );
    main(
        c,
        "process.mainModule.require('electron').BrowserWindow.getAllWindows()[0].webContents.send('fixture:ping', 'x', 'e2e-pw-42'), 1",
    );
    let log = c.ok("get_ipc_log", json!({}));
    let entry = &log["entries"][0];
    assert_eq!(entry["channel"], "fixture:ping", "{log}");
    assert_eq!(entry["direction"], "main->renderer");
    assert!(
        !log.to_string().contains("e2e-pw-42"),
        "secret leaked: {log}"
    );
    let schema = c.ok("ipc_schema_inference", json!({}));
    assert_eq!(
        schema["channels"]["fixture:ping"]["typescriptSignature"],
        "(arg0: string, arg1: string) => void",
        "{schema}"
    );
    let before = main(c, "global.__FIXTURE_ECHO_CALLS__").as_u64().unwrap();
    let fuzz = c.ok(
        "ipc_fuzz_and_verify",
        json!({ "channels": ["fixture:echo"], "iterations": 2 }),
    );
    assert_eq!(fuzz["totalProbes"], 2, "{fuzz}");
    assert_eq!(fuzz["status"], "hardened");
    assert_eq!(
        main(c, "global.__FIXTURE_ECHO_CALLS__").as_u64().unwrap(),
        before + 2,
        "the probes must reach the main process"
    );

    // Mocks.
    let mocked = c.ok(
        "mock_electron_api",
        json!({ "module": "shell", "method": "openExternal", "returns": true }),
    );
    assert_eq!(mocked["mocked"], true, "{mocked}");
    assert_eq!(
        main(
            c,
            "process.mainModule.require('electron').shell.openExternal('https://x.invalid')"
        ),
        true
    );
    let calls = c.ok(
        "get_mock_calls",
        json!({ "module": "shell", "method": "openExternal" }),
    );
    assert_eq!(calls["callCount"], 1, "{calls}");
    assert_eq!(calls["calls"][0]["args"][0], "https://x.invalid");
    let restored = c.ok("restore_electron_mocks", json!({ "module": "shell" }));
    assert_eq!(restored["restored"], json!(["shell.openExternal"]));
    let calls = c.ok(
        "get_mock_calls",
        json!({ "module": "shell", "method": "openExternal" }),
    );
    assert_eq!(calls["callCount"], 0);

    // Menu and shortcuts.
    let menu = c.ok("get_application_menu", json!({}));
    assert_eq!(menu["hasMenu"], true);
    assert_eq!(
        menu["items"][0]["submenu"][0]["path"], "File > Fixture Action",
        "{menu}"
    );
    let clicked = c.ok(
        "click_menu_item",
        json!({ "path": "File > Fixture Action" }),
    );
    assert_eq!(clicked["clicked"], true);
    assert_eq!(main(c, "global.__FIXTURE_MENU_CLICKED__"), true);
    let nope = c.err("click_menu_item", json!({ "path": "Nope" }));
    assert!(
        nope.contains("Menu item not found for path/id/role: Nope"),
        "{nope}"
    );
    let shortcut = c.ok(
        "trigger_shortcut",
        json!({ "accelerator": "CommandOrControl+Shift+P" }),
    );
    assert_eq!(shortcut["windowFound"], true, "{shortcut}");

    // Window and OS integration.
    let link = c.ok("open_deep_link", json!({ "url": "fixture://open?x=1" }));
    assert_eq!(link["recorded"], "fixture://open?x=1", "{link}");
    let focus = c.ok("focus_window", json!({}));
    assert_eq!(focus["ok"], true);
    let bounds = c.ok("set_window_bounds", json!({ "width": 700, "height": 500 }));
    assert_eq!(bounds["bounds"]["width"], 700, "{bounds}");
    assert_eq!(bounds["bounds"]["height"], 500);
    let perm = c.ok(
        "set_permission",
        json!({ "permission": "notifications", "grant": true }),
    );
    assert_eq!(perm["checked"], "granted", "{perm}");
    let old = c.ok("get_clipboard", json!({}));
    let set = c.ok("set_clipboard", json!({ "text": "e2e-clip" }));
    assert_eq!(set["text"], "e2e-clip");
    assert_eq!(c.ok("get_clipboard", json!({}))["text"], "e2e-clip");
    c.ok(
        "set_clipboard",
        json!({ "text": old["text"].as_str().unwrap_or("") }),
    );
    let apps = c.ok("find_installed_apps", json!({}));
    assert!(apps["apps"].is_array(), "{apps}");

    // repro_bundle: a zip with the report, secret masked everywhere.
    let zip = out_dir.join("repro.zip");
    let bundle = c.ok(
        "repro_bundle",
        json!({ "outputPath": zip, "notes": "e2e note e2e-pw-42" }),
    );
    assert_eq!(bundle["summary"]["health"], "healthy", "{bundle}");
    assert!(
        bundle["artifactUri"]
            .as_str()
            .unwrap()
            .starts_with("electron://artifact/")
    );
    assert!(
        !bundle["reportMarkdown"]
            .as_str()
            .unwrap()
            .contains("e2e-pw-42")
    );
    let bytes = std::fs::read(&zip).unwrap();
    assert!(bytes.starts_with(b"PK\x03\x04"));
    for name in [
        "repro-report.md",
        "manifest.json",
        "page.mhtml",
        "network.har",
    ] {
        assert!(
            bytes.windows(name.len()).any(|w| w == name.as_bytes()),
            "{name} missing from the bundle"
        );
    }
    assert!(
        !bytes.windows(9).any(|w| w == b"e2e-pw-42"),
        "secret leaked into the bundle"
    );
    let refused = c.err(
        "repro_bundle",
        json!({ "outputPath": dirs_home().join(".ssh").join("x.zip") }),
    );
    assert!(refused.starts_with("Refusing"), "{refused}");

    // run_script reaches the main-process tools too.
    let script = c.ok(
        "run_script",
        json!({ "script": [
            { "tool": "evaluate_main", "args": { "expression": "6 * 7" } },
            { "tool": "get_process_health" },
        ] }),
    );
    assert_eq!(script["success"], true, "{script}");
    assert_eq!(
        script["timeline"][0]["result"]["result"]["result"]["value"],
        42
    );

    // Resources and prompts.
    let logs = c.request(
        "resources/read",
        json!({ "uri": format!("electron://logs/{pid}") }),
    );
    assert!(!logs.to_string().contains("e2e-pw-42"), "{logs}");
    let list = c.request("resources/list", json!({}));
    let uris: Vec<&str> = list["result"]["resources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["uri"].as_str().unwrap())
        .collect();
    assert!(uris.contains(&format!("electron://process/{pid}").as_str()));
    assert!(uris.iter().any(|u| u.starts_with("electron://cdp/")));
    assert!(uris.iter().any(|u| u.starts_with("electron://artifact/")));
    let process = c.request(
        "resources/read",
        json!({ "uri": format!("electron://process/{pid}") }),
    );
    assert!(
        process["result"]["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains(&pid)
    );
    let prompt = c.request(
        "prompts/get",
        json!({ "name": "debug_blank_window", "arguments": { "processId": pid } }),
    );
    assert!(
        prompt["result"]["messages"][0]["content"]["text"]
            .as_str()
            .unwrap()
            .contains(&pid)
    );

    c.ok("stop_app", json!({ "processId": pid }));
}

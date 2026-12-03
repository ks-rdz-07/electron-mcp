//! Parity: run the Node server (`node dist/index.js`) and the Rust binary over
//! stdio, list tools and call every knowledge tool with the same arguments,
//! and require identical input schemas and identical output text.
//!
//! Needs Node and a built `dist/index.js` (`npm ci && npm run build` at the
//! repo root). Without them the test is skipped, unless `REQUIRE_PARITY` is
//! set (CI sets it), in which case it fails.
//!
//! Differences that are expected and therefore not compared:
//! - `execution.taskSupport` in each tool definition: the Node SDK adds it;
//!   rmcp 3.12's `Tool` type has no such field. Name, description,
//!   inputSchema and annotations are compared exactly.
//! - Resource templates (`resources/templates/list`) differ only in JSON key
//!   order when serialised; here they are compared as parsed values.
//! - `repro_bundle` (not compared byte for byte, it writes a zip and reports
//!   the time): the Rust report has no Node.js version line and the zip is
//!   stored, not deflated. `find_installed_apps` lists machine state, so only
//!   its error flag is compared. Main-process tools need a live app: the
//!   cases here are the no-app and argument-error paths, and
//!   `tests/e2e.rs` drives the rest.
//! - Runtime tools: only cases that need no running Electron app are compared
//!   here (no process, a closed port, a missing app path, argument errors).
//!   `find_apps` and `doctor` report machine state (process list, Node
//!   version, uptime), so for them only the error flag is compared. The
//!   end-to-end test (`tests/e2e.rs`) drives a real app.
//! - `run_script` reports timings: every `durationMs` is zeroed before the
//!   comparison. Its `if` / `expect.js` predicates run in the app page in
//!   Rust, so the cases here use only `"true"`, `"false"` and the non-JS
//!   expectations.
//! - `isError: false` on success: rmcp writes it, the Node SDK omits it. The
//!   flag is compared as a boolean.
//! - Validation errors: both servers return `isError: true` with the same
//!   `MCP error -32602: Input validation error: Invalid arguments for tool
//!   <name>:` prefix, but the detail after it is zod's wording in Node and a
//!   shorter message in Rust (custom zod messages are not in the JSON
//!   schema). Only the prefix is compared.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

struct Client {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
    /// The server's `initialize` result.
    init: Value,
}

impl Client {
    fn spawn(cmd: &str, args: &[&str]) -> Client {
        let mut child = Command::new(cmd)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap_or_else(|e| panic!("spawn {cmd}: {e}"));
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut c = Client {
            child,
            stdin,
            stdout,
            next_id: 1,
            init: Value::Null,
        };
        let init = c.request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "parity", "version": "0" }
            }),
        );
        assert!(init.get("result").is_some(), "initialize failed: {init}");
        c.init = init["result"].clone();
        c.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        c
    }

    fn send(&mut self, msg: Value) {
        writeln!(self.stdin, "{msg}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        loop {
            let mut line = String::new();
            let n = self.stdout.read_line(&mut line).unwrap();
            assert!(n > 0, "server closed stdout while waiting for {method}");
            let msg: Value = serde_json::from_str(&line).unwrap();
            if msg["id"] == id {
                return msg;
            }
        }
    }

    fn call(&mut self, name: &str, args: &Value) -> (String, bool) {
        let resp = self.request("tools/call", json!({ "name": name, "arguments": args }));
        let result = &resp["result"];
        let text = result["content"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("{name}: no text in {resp}"))
            .to_string();
        (text, result["isError"].as_bool().unwrap_or(false))
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn servers() -> Option<(Client, Client)> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let dist = root.join("dist").join("index.js");
    let node_ok = Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !dist.exists() || !node_ok {
        let why = format!(
            "parity needs node and {} (run `npm ci && npm run build`)",
            dist.display()
        );
        assert!(std::env::var_os("REQUIRE_PARITY").is_none(), "{why}");
        eprintln!("skipping: {why}");
        return None;
    }
    let node = Client::spawn("node", &[dist.to_str().unwrap()]);
    let rust = Client::spawn(env!("CARGO_BIN_EXE_electronjs-desktop-mcp-tool"), &[]);
    Some((node, rust))
}

const PREFIX: &str = "MCP error -32602: Input validation error: Invalid arguments for tool ";

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// Runtime tool calls that need no Electron app. Every runtime tool has one.
fn runtime_cases() -> Vec<(&'static str, Value)> {
    let port = free_port();
    vec![
        ("list_apps", json!({})),
        ("list_targets", json!({})),
        ("list_targets", json!({ "processId": "nope" })),
        ("stop_app", json!({})),
        ("stop_app", json!({ "processId": "nope" })),
        ("diagnose", json!({ "processId": "nope" })),
        (
            "discover_apps",
            json!({ "startPort": port, "endPort": port }),
        ),
        ("discover_apps", json!({ "startPort": 0 })),
        ("attach", json!({ "debugPort": port })),
        ("attach", json!({ "debugPort": 80 })),
        ("attach_by_pid", json!({ "pid": 2_000_000_000u32 })),
        ("attach_by_pid", json!({ "pid": -1 })),
        (
            "start_app",
            json!({ "appPath": "no-such-electron-app-dir" }),
        ),
        ("start_app", json!({})),
        ("find_apps", json!({})),
        ("doctor", json!({ "sampleFreePort": false })),
        ("get_console_messages", json!({})),
        ("get_console_messages", json!({ "processId": "nope" })),
        ("evaluate", json!({ "expression": "1" })),
        ("evaluate", json!({})),
        ("evaluate", json!({ "expression": "1", "role": "nope" })),
        ("screenshot", json!({})),
        ("screenshot", json!({ "quality": 101 })),
        ("save_screenshot", json!({ "path": "shot.png" })),
        ("get_dom", json!({})),
        ("query_selector", json!({ "selector": "a" })),
        ("query_selector", json!({ "selector": "a", "limit": 101 })),
        ("reload", json!({})),
        ("page_info", json!({ "processId": "nope" })),
        ("navigate", json!({ "url": "about:blank" })),
        ("wait_for", json!({})),
        ("wait_for", json!({ "selector": "" })),
        ("wait_for", json!({ "countSelector": "li" })),
        ("wait_for", json!({ "selector": "a", "minCount": 2 })),
        ("wait_for", json!({ "selector": "a" })),
        ("click", json!({})),
        ("click", json!({ "selector": "a", "button": "back" })),
        ("type_text", json!({ "text": "x" })),
        ("press_key", json!({ "key": "Enter" })),
        ("press_key", json!({ "key": "a", "modifiers": ["Hyper"] })),
        ("get_logs", json!({})),
        ("get_logs", json!({ "processId": "nope" })),
        ("pause", json!({})),
        ("resume", json!({ "processId": "nope" })),
        ("cdp_command", json!({ "method": "Runtime.evaluate" })),
        ("cdp_command", json!({ "method": "nodots" })),
        ("click", json!({ "ref": "e1" })),
        ("hover", json!({})),
        ("hover", json!({ "ref": "e1" })),
        ("scroll", json!({ "deltaY": 10 })),
        ("drag", json!({ "fromSelector": "a", "toSelector": "b" })),
        ("drag", json!({ "fromSelector": "a" })),
        ("type_text", json!({ "text": "x", "ref": "e1" })),
        ("set_console_live", json!({ "enabled": true })),
        ("set_console_live", json!({ "enabled": false })),
        ("set_console_live", json!({})),
        ("get_cookies", json!({})),
        ("set_cookie", json!({ "name": "a", "value": "b" })),
        ("delete_cookie", json!({ "name": "a" })),
        ("get_storage", json!({ "kind": "sessionStorage" })),
        ("get_storage", json!({ "kind": "cookies" })),
        ("set_storage", json!({ "entries": { "a": "1" } })),
        ("clear_buffers", json!({})),
        ("clear_buffers", json!({ "processId": "nope", "ipc": true })),
        ("snapshot", json!({})),
        ("vision", json!({})),
        ("highlight", json!({ "selector": "a" })),
        ("click_ax", json!({ "name": "Go" })),
        ("type_ax", json!({ "name": "x", "text": "y" })),
        ("handle_dialog", json!({ "action": "accept" })),
        ("handle_dialog", json!({ "action": "maybe" })),
        ("assert_ui", json!({})),
        ("select_option", json!({ "selector": "a", "value": "x" })),
        (
            "act_and_verify",
            json!({ "action": { "type": "click", "selector": "a" }, "assertion": {} }),
        ),
        ("triage", json!({})),
        ("save_storage_state", json!({})),
        ("load_storage_state", json!({ "processId": "nope" })),
        ("fill_form", json!({ "fields": { "a": "b" } })),
        ("responsive_theme_matrix", json!({})),
        ("run_script", json!({})),
        ("run_script", json!({ "script": 5 })),
        ("run_script", json!({ "script": "no-such-script.json" })),
        (
            "run_script",
            json!({ "script": [{ "tool": "electron_knowledge_version", "args": { "x": "{{env.PATH}}" } }] }),
        ),
        (
            "run_script",
            json!({
                "script": [
                    { "name": "skip", "tool": "click", "args": { "selector": "#a" }, "if": "false" },
                    { "tool": "electron_knowledge_version", "assign": "kv", "if": "true",
                      "expect": { "status": "success", "contains": "Electron" } },
                    { "tool": "electron_knowledge_version", "expect": { "equals": { "path": "nope", "value": 1 } },
                      "retry": { "maxAttempts": 2, "delayMs": 1 }, "onError": "continue" },
                    { "tool": "no_such_tool", "args": { "v": "{{vars.kv.missing}}-{{steps[1].status}}" } },
                    { "tool": "electron_knowledge_version" },
                ],
                "variables": { "n": 1 },
                "captureFailureArtifacts": false,
                "exportAs": "playwright",
            }),
        ),
        (
            "run_script",
            json!({ "script": "[{\"tool\":\"type_text\",\"args\":{\"text\":\"hi\"}}]", "exportAs": "json", "stopOnFirstError": false }),
        ),
        // Stage 4: network and profile tools without a running app.
        ("get_network_log", json!({})),
        ("get_network_log", json!({ "processId": "nope" })),
        ("get_response_body", json!({ "requestId": "1" })),
        (
            "get_response_body",
            json!({ "requestId": "1", "processId": "nope" }),
        ),
        ("block_urls", json!({ "urls": ["*"] })),
        ("block_urls", json!({ "urls": ["*"], "processId": "nope" })),
        ("set_extra_headers", json!({ "headers": { "x": "y" } })),
        (
            "set_extra_headers",
            json!({ "headers": { "x": "y" }, "processId": "nope" }),
        ),
        (
            "network_stub",
            json!({ "urlPattern": "*", "action": "fulfill" }),
        ),
        (
            "network_stub",
            json!({ "urlPattern": "*", "action": "fulfill", "processId": "nope" }),
        ),
        ("clear_network_stubs", json!({})),
        ("clear_network_stubs", json!({ "processId": "nope" })),
        ("wait_network_idle", json!({})),
        ("wait_network_idle", json!({ "processId": "nope" })),
        ("export_har", json!({})),
        ("export_har", json!({ "processId": "nope" })),
        ("emulate_network", json!({ "offline": true })),
        (
            "emulate_network",
            json!({ "offline": true, "processId": "nope" }),
        ),
        ("get_downloads", json!({})),
        ("get_downloads", json!({ "processId": "nope" })),
        ("network_failure_report", json!({})),
        ("network_failure_report", json!({ "processId": "nope" })),
        ("offline_resilience_check", json!({})),
        ("offline_resilience_check", json!({ "processId": "nope" })),
        ("start_tracing", json!({})),
        ("start_tracing", json!({ "processId": "nope" })),
        ("stop_tracing", json!({})),
        ("stop_tracing", json!({ "processId": "nope" })),
        ("get_performance_metrics", json!({})),
        ("get_performance_metrics", json!({ "processId": "nope" })),
        ("start_cpu_profile", json!({})),
        ("start_cpu_profile", json!({ "processId": "nope" })),
        ("stop_cpu_profile", json!({})),
        ("stop_cpu_profile", json!({ "processId": "nope" })),
        ("heap_snapshot", json!({})),
        ("heap_snapshot", json!({ "processId": "nope" })),
        ("diff_screenshot", json!({ "baselinePath": "b.png" })),
        (
            "diff_screenshot",
            json!({ "baselinePath": "b.png", "processId": "nope" }),
        ),
        ("get_audit_issues", json!({})),
        ("get_audit_issues", json!({ "processId": "nope" })),
        ("start_coverage", json!({})),
        ("start_coverage", json!({ "processId": "nope" })),
        ("stop_coverage", json!({})),
        ("stop_coverage", json!({ "processId": "nope" })),
        (
            "set_file_input",
            json!({ "selector": "input", "files": ["a.txt"] }),
        ),
        (
            "set_file_input",
            json!({ "selector": "input", "files": ["a.txt"], "processId": "nope" }),
        ),
        ("emulate", json!({ "clear": true })),
        ("emulate", json!({ "clear": true, "processId": "nope" })),
        ("start_screencast", json!({})),
        ("start_screencast", json!({ "processId": "nope" })),
        ("stop_screencast", json!({})),
        ("stop_screencast", json!({ "processId": "nope" })),
        ("set_breakpoint", json!({ "lineNumber": 0, "url": "x" })),
        (
            "set_breakpoint",
            json!({ "lineNumber": 0, "url": "x", "processId": "nope" }),
        ),
        ("remove_breakpoint", json!({ "breakpointId": "1" })),
        (
            "remove_breakpoint",
            json!({ "breakpointId": "1", "processId": "nope" }),
        ),
        (
            "resolve_stack",
            json!({ "frames": [{ "url": "x", "lineNumber": 0 }] }),
        ),
        (
            "resolve_stack",
            json!({ "frames": [{ "url": "x", "lineNumber": 0 }], "processId": "nope" }),
        ),
        ("perf_audit", json!({})),
        ("perf_audit", json!({ "processId": "nope" })),
        ("capture_mhtml", json!({})),
        ("capture_mhtml", json!({ "processId": "nope" })),
        ("virtual_clock", json!({ "policy": "pause" })),
        (
            "virtual_clock",
            json!({ "policy": "pause", "processId": "nope" }),
        ),
        ("print_pdf", json!({})),
        ("print_pdf", json!({ "processId": "nope" })),
        ("perf_snapshot", json!({})),
        ("perf_snapshot", json!({ "processId": "nope" })),
        ("leak_check", json!({})),
        ("leak_check", json!({ "processId": "nope" })),
        ("get_response_body", json!({})),
        ("network_stub", json!({})),
        ("diff_screenshot", json!({})),
        ("set_file_input", json!({})),
        ("set_breakpoint", json!({})),
        ("resolve_stack", json!({})),
        ("virtual_clock", json!({})),
        // Stage 5: main-process and composite tools without a running app.
        ("repro_bundle", json!({})),
        ("repro_bundle", json!({"processId":"nope"})),
        ("evaluate_main", json!({"expression":"1"})),
        (
            "evaluate_main",
            json!({"expression":"1","processId":"nope"}),
        ),
        ("evaluate_main", json!({})),
        ("main_state", json!({})),
        ("main_state", json!({"processId":"nope"})),
        ("ipc_tap", json!({})),
        ("ipc_tap", json!({"processId":"nope"})),
        ("get_ipc_log", json!({})),
        ("get_ipc_log", json!({"processId":"nope"})),
        ("find_installed_apps", json!({})),
        ("webcontents_topology", json!({})),
        ("webcontents_topology", json!({"processId":"nope"})),
        ("open_deep_link", json!({"url":"app://x"})),
        (
            "open_deep_link",
            json!({"url":"app://x","processId":"nope"}),
        ),
        ("open_deep_link", json!({})),
        ("focus_window", json!({})),
        ("focus_window", json!({"processId":"nope"})),
        ("get_clipboard", json!({})),
        ("get_clipboard", json!({"processId":"nope"})),
        ("set_clipboard", json!({"text":"x"})),
        ("set_clipboard", json!({"text":"x","processId":"nope"})),
        (
            "set_permission",
            json!({"permission":"notifications","grant":true}),
        ),
        (
            "set_permission",
            json!({"permission":"notifications","grant":true,"processId":"nope"}),
        ),
        ("set_permission", json!({})),
        ("set_window_bounds", json!({"width":100})),
        ("set_window_bounds", json!({"width":100,"processId":"nope"})),
        ("electron_security_audit", json!({})),
        ("electron_security_audit", json!({"processId":"nope"})),
        ("ipc_invoke", json!({"channel":"c"})),
        ("ipc_invoke", json!({"channel":"c","processId":"nope"})),
        ("ipc_invoke", json!({})),
        ("ipc_schema_inference", json!({})),
        ("ipc_schema_inference", json!({"processId":"nope"})),
        (
            "mock_electron_api",
            json!({"module":"shell","method":"openExternal"}),
        ),
        (
            "mock_electron_api",
            json!({"module":"shell","method":"openExternal","processId":"nope"}),
        ),
        ("mock_electron_api", json!({})),
        (
            "get_mock_calls",
            json!({"module":"shell","method":"openExternal"}),
        ),
        (
            "get_mock_calls",
            json!({"module":"shell","method":"openExternal","processId":"nope"}),
        ),
        ("get_mock_calls", json!({})),
        ("restore_electron_mocks", json!({})),
        ("restore_electron_mocks", json!({"processId":"nope"})),
        ("get_application_menu", json!({})),
        ("get_application_menu", json!({"processId":"nope"})),
        ("click_menu_item", json!({"path":"File"})),
        ("click_menu_item", json!({"path":"File","processId":"nope"})),
        ("trigger_shortcut", json!({"accelerator":"Ctrl+P"})),
        (
            "trigger_shortcut",
            json!({"accelerator":"Ctrl+P","processId":"nope"}),
        ),
        ("trigger_shortcut", json!({})),
        ("get_process_health", json!({})),
        ("get_process_health", json!({"processId":"nope"})),
        (
            "ipc_fuzz_and_verify",
            json!({"channels":["c"],"iterations":1}),
        ),
        (
            "ipc_fuzz_and_verify",
            json!({"channels":["c"],"iterations":1,"processId":"nope"}),
        ),
        ("set_clipboard", json!({})),
        ("click_menu_item", json!({})),
        ("set_window_bounds", json!({ "width": 0 })),
        ("ipc_fuzz_and_verify", json!({ "iterations": 0 })),
        (
            "repro_bundle",
            json!({ "outputPath": "x.zip", "processId": "nope" }),
        ),
    ]
}

/// Timings differ run to run: zero every `durationMs`.
fn without_timings(text: &str) -> String {
    let re = regex::Regex::new(r#""durationMs": \d+"#).unwrap();
    re.replace_all(text, r#""durationMs": 0"#).into_owned()
}

fn cases() -> Vec<(&'static str, Value)> {
    let preload_raw = "const { contextBridge, ipcRenderer } = require('electron');\ncontextBridge.exposeInMainWorld('api', { ipcRenderer });\nipcRenderer.on('x', () => {});\nwindow.foo = 1;\nipcRenderer.sendSync('y');";
    let main_ipc = "const { ipcMain, shell } = require('electron');\nipcMain.handle('open', (e, url) => shell.openExternal(url));\nshell.openExternal(\"https://example.com/a_(b)\");";
    let bw = "{ nodeIntegration: true, contextIsolation: false, sandbox: false, webSecurity: false, allowRunningInsecureContent: true, experimentalFeatures: true, enableBlinkFeatures: 'X' }";
    let big_pkg = {
        let deps: serde_json::Map<String, Value> = (0..25)
            .map(|i| (format!("dep{i}"), json!("1.0.0")))
            .collect();
        json!({ "dependencies": deps, "devDependencies": {} }).to_string()
    };
    vec![
        // electron_scaffold_ipc_channel
        (
            "electron_scaffold_ipc_channel",
            json!({ "channelName": "get-user-data", "direction": "renderer-to-main", "description": "Fetches user\nprofile", "args": "{ userId: string }", "returnType": "{ name: string }", "apiNamespace": "users" }),
        ),
        (
            "electron_scaffold_ipc_channel",
            json!({ "channelName": "log-event", "direction": "renderer-to-main", "description": "Logs" }),
        ),
        (
            "electron_scaffold_ipc_channel",
            json!({ "channelName": "data-updated", "direction": "main-to-renderer", "description": "Push", "args": "string" }),
        ),
        (
            "electron_scaffold_ipc_channel",
            json!({ "channelName": "sync:state", "direction": "bidirectional", "description": "Sync", "returnType": "number" }),
        ),
        (
            "electron_scaffold_ipc_channel",
            json!({ "channelName": "ping", "direction": "bidirectional", "description": "Ping", "args": "void" }),
        ),
        (
            "electron_scaffold_ipc_channel",
            json!({ "channelName": "bad name", "direction": "bidirectional", "description": "x" }),
        ),
        // electron_generate_preload_bridge
        (
            "electron_generate_preload_bridge",
            json!({ "methods": [
            { "name": "openFile", "channel": "open-file", "type": "invoke", "args": "{ path: string }", "returnType": "string[]", "description": "Opens\r\na file" },
            { "name": "log", "channel": "log\"x", "type": "send", "args": "void" },
            { "name": "onUpdate", "channel": "update", "type": "on" },
            { "name": "onData", "channel": "data", "type": "on", "args": "number" },
            { "name": "ping", "channel": "ping", "type": "invoke" }
        ], "namespace": "bridge" }),
        ),
        ("electron_generate_preload_bridge", json!({ "methods": [] })),
        (
            "electron_generate_preload_bridge",
            json!({ "methods": [{ "name": "1bad", "channel": "c", "type": "send" }] }),
        ),
        // electron_audit_ipc_security
        ("electron_audit_ipc_security", json!({})),
        (
            "electron_audit_ipc_security",
            json!({ "preloadCode": preload_raw }),
        ),
        (
            "electron_audit_ipc_security",
            json!({ "preloadCode": "contextBridge.exposeInMainWorld('api', { get: () => ipcRenderer.invoke('get'), on: (cb) => { const h = (_e, d) => cb(d); ipcRenderer.on('x', h); return () => ipcRenderer.removeListener('x', h); } });\nif (typeof window.api === 'undefined') {}" }),
        ),
        (
            "electron_audit_ipc_security",
            json!({ "mainCode": main_ipc }),
        ),
        (
            "electron_audit_ipc_security",
            json!({ "mainCode": "ipcMain.handle('x', (event) => { const u = new URL(event.senderFrame.url); });" }),
        ),
        (
            "electron_audit_ipc_security",
            json!({ "rendererCode": "import { ipcRenderer } from 'electron';" }),
        ),
        (
            "electron_audit_ipc_security",
            json!({ "rendererCode": "// import { ipcRenderer } from 'electron';\nwindow.api.go();" }),
        ),
        (
            "electron_audit_ipc_security",
            json!({ "preloadCode": "const { ipcRenderer } = require('electron'); ipcRenderer.send('x');" }),
        ),
        // electron_generate_window_manager
        (
            "electron_generate_window_manager",
            json!({ "windows": [
            { "id": "main", "title": "Main \"App\"\n" },
            { "id": "settings", "title": "Settings", "width": 640.5, "height": 0, "type": "modal" },
            { "id": "tools", "title": "Tools", "type": "panel", "url": "/index.html#/tools" }
        ] }),
        ),
        (
            "electron_generate_window_manager",
            json!({ "windows": [{ "id": "dialog", "title": "D", "type": "modal" }], "persistState": false }),
        ),
        ("electron_generate_window_manager", json!({ "windows": [] })),
        (
            "electron_generate_window_manager",
            json!({ "windows": [{ "id": "main", "title": "A\u{2028}B\u{2029}C" }] }),
        ),
        (
            "electron_generate_window_manager",
            json!({ "windows": [{ "id": "x", "title": "x", "url": "a$b" }] }),
        ),
        // electron_explain_process_model
        (
            "electron_explain_process_model",
            json!({ "topic": "overview" }),
        ),
        (
            "electron_explain_process_model",
            json!({ "topic": "overview", "electronVersion": "11" }),
        ),
        (
            "electron_explain_process_model",
            json!({ "topic": "main-process", "electronVersion": "15" }),
        ),
        (
            "electron_explain_process_model",
            json!({ "topic": "main-process" }),
        ),
        (
            "electron_explain_process_model",
            json!({ "topic": "renderer-process", "electronVersion": "19" }),
        ),
        (
            "electron_explain_process_model",
            json!({ "topic": "renderer-process" }),
        ),
        (
            "electron_explain_process_model",
            json!({ "topic": "preload-scripts", "electronVersion": "44" }),
        ),
        (
            "electron_explain_process_model",
            json!({ "topic": "preload-scripts" }),
        ),
        (
            "electron_explain_process_model",
            json!({ "topic": "context-isolation", "electronVersion": "10" }),
        ),
        (
            "electron_explain_process_model",
            json!({ "topic": "context-isolation" }),
        ),
        (
            "electron_explain_process_model",
            json!({ "topic": "sandbox", "electronVersion": "garbage" }),
        ),
        (
            "electron_explain_process_model",
            json!({ "topic": "sandbox", "electronVersion": " 18x" }),
        ),
        (
            "electron_explain_process_model",
            json!({ "topic": "utility-process", "electronVersion": "23" }),
        ),
        (
            "electron_explain_process_model",
            json!({ "topic": "utility-process" }),
        ),
        (
            "electron_explain_process_model",
            json!({ "topic": "ipc-patterns" }),
        ),
        // electron_audit_security
        ("electron_audit_security", json!({})),
        (
            "electron_audit_security",
            json!({ "browserWindowConfig": bw, "electronVersion": "4" }),
        ),
        (
            "electron_audit_security",
            json!({ "browserWindowConfig": "{ contextIsolation: true }" }),
        ),
        (
            "electron_audit_security",
            json!({ "mainCode": "const win = new BrowserWindow({});\nwin.loadURL('http://example.com');\nwin.loadURL('http://localhost:5173');\nshell.openExternal(url);\nwin.loadURL('file:///x');\nipcMain.handle('a', () => {});\nsession.defaultSession.webRequest.onHeadersReceived(() => {});\nconst h = { 'Content-Security-Policy': 'x' };" }),
        ),
        (
            "electron_audit_security",
            json!({ "mainCode": "const win = new BaseWindow();\nwin.webContents.on('will-navigate', () => {});\nwin.webContents.setWindowOpenHandler(() => ({ action: 'deny' }));\nshell.openExternal('https://example.com');\nipcMain.on('a', (e) => e.senderFrame.origin);" }),
        ),
        (
            "electron_audit_security",
            json!({ "packageJson": "{ \"devDependencies\": { \"electron\": \"^30.1.0\" } }" }),
        ),
        (
            "electron_audit_security",
            json!({ "packageJson": "{ \"devDependencies\": { \"electron\": \"45.0.0\" } }", "electronVersion": "99999999999999999999999" }),
        ),
        ("electron_audit_security", json!({ "packageJson": "{}" })),
        (
            "electron_audit_security",
            json!({ "preloadCode": preload_raw }),
        ),
        (
            "electron_audit_security",
            json!({ "preloadCode": "const remote = require('@electron/remote');\nglobalThis.x = 2;" }),
        ),
        (
            "electron_audit_security",
            json!({ "htmlContent": "<html><!-- <meta http-equiv=\"Content-Security-Policy\"> --><webview src=\"x\"></webview></html>" }),
        ),
        (
            "electron_audit_security",
            json!({ "htmlContent": "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'self'; script-src 'unsafe-inline' 'unsafe-eval'\">" }),
        ),
        (
            "electron_audit_security",
            json!({ "htmlContent": "<meta http-equiv=\"content-security-policy\" content=\"style-src 'unsafe-inline'\">" }),
        ),
        (
            "electron_audit_security",
            json!({ "htmlContent": "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'self'\">" }),
        ),
        // electron_configure_fuses
        (
            "electron_configure_fuses",
            json!({ "level": "recommended" }),
        ),
        ("electron_configure_fuses", json!({ "level": "strict" })),
        (
            "electron_configure_fuses",
            json!({ "level": "custom", "customFuses": { "runAsNode": true, "cookieEncryption": false, "nodeOptions": true, "nodeCliInspect": true, "embeddedAsarIntegrity": false, "onlyLoadAppFromAsar": false, "loadBrowserProcessSpecificV8Snapshot": true, "grantFileProtocolExtraPrivileges": true } }),
        ),
        ("electron_configure_fuses", json!({ "level": "custom" })),
        // electron_configure_csp
        ("electron_configure_csp", json!({})),
        (
            "electron_configure_csp",
            json!({ "bundler": "webpack", "needsEval": true, "needsInlineStyles": true, "externalConnections": ["https://api.example.com", "wss://ws.example.com"], "externalImages": ["https://cdn.example.com"] }),
        ),
        (
            "electron_configure_csp",
            json!({ "bundler": "none", "needsInlineStyles": false }),
        ),
        ("electron_configure_csp", json!({ "bundler": "none" })),
        (
            "electron_configure_csp",
            json!({ "externalConnections": ["https://a.b; script-src *"] }),
        ),
        // electron_lint_security
        (
            "electron_lint_security",
            json!({ "code": "eval(x); el.innerHTML = y; shell.openExternal(u); const w = new BrowserWindow(); require('@electron/remote');" }),
        ),
        (
            "electron_lint_security",
            json!({ "code": "// eval(x)\nconst s = \"eval(x) and .innerHTML = 1\";" }),
        ),
        (
            "electron_lint_security",
            json!({ "code": "import { ipcRenderer } from 'electron'; const fs = require('fs');", "fileType": "renderer" }),
        ),
        (
            "electron_lint_security",
            json!({ "code": "contextBridge.exposeInMainWorld('electron', require('electron'));", "fileType": "preload" }),
        ),
        (
            "electron_lint_security",
            json!({ "code": "const x = 1;", "fileType": "preload" }),
        ),
        (
            "electron_lint_security",
            json!({ "code": "<div dangerouslySetInnerHTML={x} />", "fileType": "renderer" }),
        ),
        // electron_diagnose_build_error
        (
            "electron_diagnose_build_error",
            json!({ "errorOutput": "codesign failed: no signing identity found. notarytool error. signtool.exe failed" }),
        ),
        (
            "electron_diagnose_build_error",
            json!({ "errorOutput": "codesign failed: no signing identity found. signtool.exe failed", "platform": "win32", "buildTool": "electron-builder" }),
        ),
        (
            "electron_diagnose_build_error",
            json!({ "errorOutput": "gyp ERR! node-gyp rebuild failed. NODE_MODULE_VERSION 115 was compiled against a different Node.js version" }),
        ),
        (
            "electron_diagnose_build_error",
            json!({ "errorOutput": "Error: ENOENT: no such file, open '/Applications/My.app/Contents/Resources/app.asar/x'" }),
        ),
        (
            "electron_diagnose_build_error",
            json!({ "errorOutput": "Cannot find module 'x'\n    at C:\\Users\\u\\AppData\\Local\\Programs\\app\\x.js" }),
        ),
        (
            "electron_diagnose_build_error",
            json!({ "errorOutput": "Squirrel: starting up\nMODULE_NOT_FOUND" }),
        ),
        (
            "electron_diagnose_build_error",
            json!({ "errorOutput": "squirrel-helpers MODULE_NOT_FOUND" }),
        ),
        (
            "electron_diagnose_build_error",
            json!({ "errorOutput": "EPERM: operation not permitted; icon.ico invalid" }),
        ),
        (
            "electron_diagnose_build_error",
            json!({ "errorOutput": "something odd", "platform": "darwin" }),
        ),
        (
            "electron_diagnose_build_error",
            json!({ "errorOutput": "/tmp/.mount_abc123/resources ENOENT" }),
        ),
        // electron_configure_auto_update
        (
            "electron_configure_auto_update",
            json!({ "provider": "github", "githubOwner": "acme\"co", "githubRepo": "desktop" }),
        ),
        (
            "electron_configure_auto_update",
            json!({ "provider": "github" }),
        ),
        (
            "electron_configure_auto_update",
            json!({ "provider": "s3", "s3Bucket": "bucket", "autoDownload": false, "autoInstallOnQuit": false }),
        ),
        (
            "electron_configure_auto_update",
            json!({ "provider": "generic" }),
        ),
        // electron_configure_deep_linking
        (
            "electron_configure_deep_linking",
            json!({ "protocol": "MyApp://ignored/path" }),
        ),
        (
            "electron_configure_deep_linking",
            json!({ "protocol": "myapp", "singleInstance": false, "routes": [
            { "path": "/settings", "description": "Open settings" },
            { "path": "/file/*", "description": "Open\na file" }
        ] }),
        ),
        (
            "electron_configure_deep_linking",
            json!({ "protocol": "myapp", "routes": [] }),
        ),
        (
            "electron_configure_deep_linking",
            json!({ "protocol": "1bad" }),
        ),
        // electron_scaffold_project
        ("electron_scaffold_project", json!({ "name": "my-app" })),
        (
            "electron_scaffold_project",
            json!({ "name": "forge-app", "framework": "react", "buildTool": "electron-forge", "features": ["tray", "auto-update"] }),
        ),
        (
            "electron_scaffold_project",
            json!({ "name": "vue-app", "framework": "vue", "buildTool": "electron-forge", "features": ["deep-linking"] }),
        ),
        (
            "electron_scaffold_project",
            json!({ "name": "svelte.app", "framework": "svelte", "buildTool": "electron-builder", "features": ["tray"] }),
        ),
        ("electron_scaffold_project", json!({ "name": "Bad Name" })),
        // electron_migrate_version
        (
            "electron_migrate_version",
            json!({ "currentVersion": 28, "targetVersion": 45 }),
        ),
        (
            "electron_migrate_version",
            json!({ "currentVersion": 40, "targetVersion": 40 }),
        ),
        (
            "electron_migrate_version",
            json!({ "currentVersion": 33, "targetVersion": 34 }),
        ),
        (
            "electron_migrate_version",
            json!({ "currentVersion": 43, "targetVersion": 44 }),
        ),
        (
            "electron_migrate_version",
            json!({ "currentVersion": 27, "targetVersion": 45 }),
        ),
        (
            "electron_migrate_version",
            json!({ "currentVersion": 30.5, "targetVersion": 45 }),
        ),
        // electron_check_deprecated_apis
        (
            "electron_check_deprecated_apis",
            json!({ "code": "new BrowserView(); ipcRenderer.sendTo(1); wc.getPrinters(); require('@electron/remote'); win.on('new-window', f); clipboard.readHTML(); nativeImage.createFromNamedImage('x', [1]); app.isUnityRunning(); contentTracing.enableHeapProfiling(); safeStorage.encryptString('x'); session.loadExtension(p); app.runningUnderARM64Translation; systemPreferences.isInvertedColorScheme(); systemPreferences.isHighContrastColorScheme(); win.setTrafficLightPosition(p);" }),
        ),
        (
            "electron_check_deprecated_apis",
            json!({ "code": "session.loadExtension(p); new BrowserView();", "electronVersion": 30 }),
        ),
        (
            "electron_check_deprecated_apis",
            json!({ "code": "session.loadExtension(p);", "electronVersion": 0 }),
        ),
        (
            "electron_check_deprecated_apis",
            json!({ "code": "const x = 1;" }),
        ),
        // electron_audit_performance
        ("electron_audit_performance", json!({})),
        (
            "electron_audit_performance",
            json!({ "mainCode": "import sharp from \"sharp\";\nconst db = require('better-sqlite3');\nfunction f() {\n  const p = require('puppeteer');\n}\nfs.readFileSync('x'); execSync('y');\nnew BrowserWindow(); new BrowserWindow(); new BrowserWindow();" }),
        ),
        (
            "electron_audit_performance",
            json!({ "rendererCode": "import 'core-js/stable';\nrequire(\"whatwg-fetch\");\n// import 'unfetch'\nconst s = 'https://cdn.example.com/x.js';" }),
        ),
        (
            "electron_audit_performance",
            json!({ "preloadCode": "import a from 'a';\nimport b from 'b';\nimport c from 'c';\nimport d from 'd';\nimport e from 'e';\nimport f from 'f';\nimport g from 'g';\nimport h from 'h';\nimport i from 'i';\nimport j from 'j';\nimport k from 'k';" }),
        ),
        (
            "electron_audit_performance",
            json!({ "packageJson": big_pkg }),
        ),
        (
            "electron_audit_performance",
            json!({ "packageJson": "not json" }),
        ),
        (
            "electron_audit_performance",
            json!({ "packageJson": "null" }),
        ),
        (
            "electron_audit_performance",
            json!({ "mainCode": "const x = 1;" }),
        ),
        // electron_explain_concept
        (
            "electron_explain_concept",
            json!({ "concept": "process-model" }),
        ),
        (
            "electron_explain_concept",
            json!({ "concept": "context-isolation" }),
        ),
        ("electron_explain_concept", json!({ "concept": "sandbox" })),
        ("electron_explain_concept", json!({ "concept": "ipc" })),
        ("electron_explain_concept", json!({ "concept": "asar" })),
        ("electron_explain_concept", json!({ "concept": "fuses" })),
        (
            "electron_explain_concept",
            json!({ "concept": "code-signing" }),
        ),
        (
            "electron_explain_concept",
            json!({ "concept": "electron-forge-vs-electron-builder" }),
        ),
        ("electron_explain_concept", json!({ "concept": "nope" })),
        ("electron_explain_concept", json!({})),
        // electron_knowledge_version
        ("electron_knowledge_version", json!({})),
        ("electron_knowledge_version", json!({ "ignored": true })),
    ]
}

/// Everything but tools: handshake, prompts and resources, byte for byte.
fn protocol_parity(node: &mut Client, rust: &mut Client) {
    for field in [
        "protocolVersion",
        "serverInfo",
        "instructions",
        "capabilities",
    ] {
        assert_eq!(node.init[field], rust.init[field], "initialize.{field}");
    }
    for (method, key) in [
        ("prompts/list", "prompts"),
        ("resources/list", "resources"),
        ("resources/templates/list", "resourceTemplates"),
    ] {
        let n = node.request(method, json!({}))["result"][key].clone();
        let r = rust.request(method, json!({}))["result"][key].clone();
        assert!(!n.as_array().unwrap().is_empty(), "{method}");
        assert_eq!(n, r, "{method}");
    }
    let reads = [
        "electron://info",
        "electron://targets",
        "electron://artifacts",
        "electron://process/nope",
        "electron://logs/nope",
        "electron://console/nope",
        "electron://cdp/nope/nope",
        "electron://artifact/nope",
        "electron://nothing",
    ];
    for uri in reads {
        let n = node.request("resources/read", json!({ "uri": uri }));
        let r = rust.request("resources/read", json!({ "uri": uri }));
        assert_eq!(n["result"], r["result"], "resources/read {uri}");
        assert_eq!(n["error"], r["error"], "resources/read {uri}");
    }
    let prompts = [
        ("debug_blank_window", json!({ "processId": "p1" })),
        ("find_renderer_exception", json!({ "processId": "p1" })),
        (
            "ui_smoke_check",
            json!({ "processId": "p1", "selector": "#go" }),
        ),
        ("attach_and_screenshot", json!({})),
        (
            "attach_and_screenshot",
            json!({ "processId": "p1", "debugPort": "9222" }),
        ),
        (
            "vision_then_act",
            json!({ "processId": "p1", "goal": "sign in" }),
        ),
        (
            "ax_then_assert",
            json!({ "processId": "p1", "goal": "sign in" }),
        ),
        ("ui_smoke_check", json!({ "processId": "p1" })),
        ("debug_blank_window", json!({})),
        ("no_such_prompt", json!({})),
    ];
    for (name, args) in prompts {
        let p = json!({ "name": name, "arguments": args });
        let n = node.request("prompts/get", p.clone());
        let r = rust.request("prompts/get", p);
        assert_eq!(n["result"], r["result"], "prompts/get {name} {args}");
        assert_eq!(n["error"], r["error"], "prompts/get {name} {args}");
    }
}

#[test]
fn rust_server_matches_node_server() {
    let Some((mut node, mut rust)) = servers() else {
        return;
    };

    let node_tools = node.request("tools/list", json!({}))["result"]["tools"].clone();
    let rust_tools = rust.request("tools/list", json!({}))["result"]["tools"].clone();
    let rust_tools = rust_tools.as_array().unwrap();
    assert_eq!(rust_tools.len(), 129, "the Rust server lists 129 tools");
    assert_eq!(node_tools.as_array().unwrap().len(), rust_tools.len());
    for rt in rust_tools {
        let name = rt["name"].as_str().unwrap();
        let nt = node_tools
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == name)
            .unwrap_or_else(|| panic!("Node does not list {name}"));
        for field in ["description", "inputSchema", "annotations"] {
            assert_eq!(rt[field], nt[field], "{name}: {field} differs");
        }
    }
    // Same relative order as Node (runtime tools first, then knowledge tools).
    let node_order: Vec<&Value> = node_tools
        .as_array()
        .unwrap()
        .iter()
        .map(|t| &t["name"])
        .filter(|n| rust_tools.iter().any(|r| &r["name"] == *n))
        .collect();
    let rust_order: Vec<&Value> = rust_tools.iter().map(|t| &t["name"]).collect();
    assert_eq!(node_order, rust_order);

    protocol_parity(&mut node, &mut rust);

    let mut called = std::collections::HashSet::new();
    for (name, args) in runtime_cases() {
        called.insert(name);
        let (nt, ne) = node.call(name, &args);
        let (rt, re) = rust.call(name, &args);
        assert_eq!(
            ne, re,
            "{name} {args}: isError differs
node: {nt}
rust: {rt}"
        );
        if matches!(name, "find_apps" | "doctor" | "find_installed_apps") {
            continue;
        }
        if ne && nt.starts_with(PREFIX) {
            let want = format!("{PREFIX}{name}:");
            assert!(
                nt.starts_with(&want) && rt.starts_with(&want),
                "{name} {args}
node: {nt}
rust: {rt}"
            );
            continue;
        }
        if name == "run_script" {
            assert_eq!(
                without_timings(&nt),
                without_timings(&rt),
                "{name} {args}: output differs"
            );
            continue;
        }
        assert_eq!(nt, rt, "{name} {args}: output differs");
    }
    for (name, args) in cases() {
        called.insert(name);
        let (nt, ne) = node.call(name, &args);
        let (rt, re) = rust.call(name, &args);
        assert_eq!(
            ne, re,
            "{name} {args}: isError differs\nnode: {nt}\nrust: {rt}"
        );
        if ne && nt.starts_with(PREFIX) {
            let want = format!("{PREFIX}{name}:");
            assert!(
                nt.starts_with(&want) && rt.starts_with(&want),
                "{name} {args}\nnode: {nt}\nrust: {rt}"
            );
            continue;
        }
        assert_eq!(nt, rt, "{name} {args}: output differs");
    }
    for t in rust_tools {
        assert!(
            called.contains(t["name"].as_str().unwrap()),
            "no parity case for {}",
            t["name"]
        );
    }
}

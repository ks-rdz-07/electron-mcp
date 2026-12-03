//! Port of src/knowledge/tools/tools.test.ts. Handlers run without the
//! knowledge footer, as in the Node tests; schema checks go through the same
//! validation the server applies.

use electronjs_desktop_mcp_tool::knowledge::{TOOLS, call, js, run};
use serde_json::{Value, json};
use std::collections::HashSet;

fn t(name: &str, args: Value) -> String {
    run(name, &args)
}

fn valid(name: &str, args: Value) -> bool {
    call(name, args.as_object()).is_ok()
}

/// JS-semantics regex test.
fn m(pattern: &str, s: &str) -> bool {
    js::compile(pattern, "").is_match(s)
}

fn capture(pattern: &str, s: &str) -> Option<String> {
    js::compile(pattern, "")
        .captures(s)
        .map(|c| c.get(1).unwrap().as_str().to_string())
}

fn status_of(report: &str, id: u32) -> Option<String> {
    capture(&format!(r"## \[(PASS|FAIL|WARN)\] #{id}:"), report)
}

fn passed(r: &str) -> bool {
    r.contains("PASSED") || r.contains("No security issues")
}

// ── tool registration ──

#[test]
fn registration_unique_names() {
    let names: HashSet<&str> = TOOLS.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names.len(), TOOLS.len());
    assert_eq!(TOOLS.len(), 18);
}

#[test]
fn registration_electron_prefix() {
    for tool in TOOLS.iter() {
        assert!(
            tool["name"].as_str().unwrap().starts_with("electron_"),
            "{}",
            tool["name"]
        );
    }
}

#[test]
fn registration_required_fields_and_handlers() {
    for tool in TOOLS.iter() {
        let name = tool["name"].as_str().unwrap();
        assert!(
            tool["description"].as_str().is_some_and(|d| !d.is_empty()),
            "{name}"
        );
        assert!(tool["annotations"].is_object(), "{name}");
        assert!(tool["inputSchema"].is_object(), "{name}");
        assert!(
            call(name, None).is_ok()
                || call(name, None)
                    .unwrap_err()
                    .contains("Input validation error"),
            "{name}"
        );
    }
}

#[test]
fn registration_annotations() {
    for tool in TOOLS.iter() {
        let a = &tool["annotations"];
        for k in [
            "readOnlyHint",
            "destructiveHint",
            "idempotentHint",
            "openWorldHint",
        ] {
            assert!(a[k].is_boolean(), "{} missing {k}", tool["name"]);
        }
        assert_eq!(a["readOnlyHint"], true);
        assert_eq!(a["destructiveHint"], false);
    }
}

// ── electron_scaffold_ipc_channel ──

const IPC: &str = "electron_scaffold_ipc_channel";

#[test]
fn ipc_channel_rejects_unsafe_names() {
    for c in ["x\"); evil(); (\"", "a\nb", "with space", "a`b", "a$b"] {
        assert!(
            !valid(
                IPC,
                json!({ "channelName": c, "direction": "renderer-to-main", "description": "d" })
            ),
            "{c:?}"
        );
    }
    for ns in ["a-b", "1abc", "a.b", "a\"b"] {
        assert!(
            !valid(
                IPC,
                json!({ "channelName": "ok", "direction": "renderer-to-main", "description": "d", "apiNamespace": ns })
            ),
            "{ns:?}"
        );
    }
    for c in ["get-user", "app:quit", "save.settings", "open_file"] {
        assert!(
            valid(
                IPC,
                json!({ "channelName": c, "direction": "renderer-to-main", "description": "d" })
            ),
            "{c:?}"
        );
    }
}

#[test]
fn ipc_channel_collapses_description_newlines() {
    let r = t(
        IPC,
        json!({ "channelName": "do-thing", "direction": "renderer-to-main", "description": "line one\nthrow new Error('x') // line two" }),
    );
    assert!(
        r.contains("// line one throw new Error('x') // line two"),
        "{r}"
    );
}

#[test]
fn ipc_channel_renderer_to_main() {
    let r = t(
        IPC,
        json!({ "channelName": "get-user", "direction": "renderer-to-main", "description": "Fetches user data", "args": "{ userId: string }", "returnType": "{ name: string }" }),
    );
    for s in [
        "ipcMain.handle",
        "ipcRenderer.invoke",
        "contextBridge",
        "get-user",
        "getUser",
    ] {
        assert!(r.contains(s), "{s}");
    }
}

#[test]
fn ipc_channel_main_to_renderer() {
    let r = t(
        IPC,
        json!({ "channelName": "progress-update", "direction": "main-to-renderer", "description": "Streams progress to the renderer", "args": "{ percent: number }" }),
    );
    assert!(r.contains("progress-update"));
    assert!(r.contains("ipcRenderer.on"));
    assert!(r.contains("removeListener"));
}

#[test]
fn ipc_channel_main_to_renderer_has_no_leading_comma() {
    let r = t(
        IPC,
        json!({ "channelName": "progress-update", "direction": "main-to-renderer", "description": "Streams progress", "args": "{ percent: number }" }),
    );
    let preload =
        capture(r"## Preload Script\n\n```typescript\n([\s\S]*?)\n```", &r).expect("preload block");
    assert!(!m(r"\{\s*//[^\n]*\n\s*,", &preload), "{preload}");
    assert!(
        m(r"\{\s*//[^\n]*\n\s*onProgressUpdate:", &preload),
        "{preload}"
    );
}

#[test]
fn ipc_channel_bidirectional() {
    let r = t(
        IPC,
        json!({ "channelName": "stream-data", "direction": "bidirectional", "description": "Streams data bidirectionally", "args": "{ chunk: string }", "returnType": "{ ack: boolean }" }),
    );
    assert!(r.contains("ipcMain.handle"));
    assert!(m(r"streamData:\s*\(", &r));
    assert!(m(r"onStreamData:\s*\(callback", &r));
    assert!(r.contains("ipcRenderer.invoke"));
    assert!(r.contains("ipcRenderer.on"));
    assert!(r.contains("removeListener"));
}

// ── electron_generate_preload_bridge ──

const BRIDGE: &str = "electron_generate_preload_bridge";

#[test]
fn bridge_rejects_bad_method_name() {
    assert!(!valid(
        BRIDGE,
        json!({ "methods": [{ "name": "bad-name", "channel": "c", "type": "invoke" }] })
    ));
}

#[test]
fn bridge_json_escapes_channel() {
    let r = t(
        BRIDGE,
        json!({ "methods": [{ "name": "doThing", "channel": "a\"b", "type": "invoke" }] }),
    );
    assert!(r.contains(&js::json_str("a\"b")), "{r}");
}

#[test]
fn bridge_multiple_methods() {
    let r = t(
        BRIDGE,
        json!({ "methods": [
        { "name": "openFile", "channel": "open-file", "type": "invoke", "returnType": "string" },
        { "name": "onProgress", "channel": "progress", "type": "on", "args": "{ pct: number }" }
    ], "namespace": "myAPI" }),
    );
    for s in [
        "contextBridge.exposeInMainWorld",
        "myAPI",
        "openFile",
        "ipcRenderer.invoke",
        "onProgress",
        "removeListener",
        "interface MyAPI",
    ] {
        assert!(r.contains(s), "{s}");
    }
}

#[test]
fn bridge_send_methods() {
    let r = t(
        BRIDGE,
        json!({ "methods": [{ "name": "logEvent", "channel": "log-event", "type": "send", "args": "{ action: string }" }] }),
    );
    assert!(m(r"ipcRenderer\.send\(", &r), "{r}");
    assert!(!m(r"ipcRenderer\.invoke", &r), "{r}");
    assert!(r.contains("logEvent"));
    assert!(
        m(
            r"logEvent\(args:\s*\{\s*action:\s*string\s*\}\):\s*void",
            &r
        ),
        "{r}"
    );
}

// ── electron_audit_ipc_security ──

const AUDIT_IPC: &str = "electron_audit_ipc_security";
const UNVALIDATED: &str = "shell.openExternal with potentially unvalidated URL";

#[test]
fn audit_ipc_safe_bridge_with_unrelated_reference() {
    let r = t(
        AUDIT_IPC,
        json!({ "preloadCode": "contextBridge.exposeInMainWorld('api', { getData: () => ipcRenderer.invoke('d') });\nconst debug = { contextBridge, ipcRenderer };" }),
    );
    assert!(passed(&r), "{r}");
}

#[test]
fn audit_ipc_raw_exposure_is_critical() {
    let r = t(
        AUDIT_IPC,
        json!({ "preloadCode": "contextBridge.exposeInMainWorld('api', { ipcRenderer })" }),
    );
    assert!(r.contains("CRITICAL"));
    assert!(r.contains("ipcRenderer"));
}

#[test]
fn audit_ipc_send_sync_is_low() {
    let r = t(
        AUDIT_IPC,
        json!({ "preloadCode": "const x = ipcRenderer.sendSync('channel')" }),
    );
    assert!(r.contains("sendSync"));
    assert!(r.contains("LOW"), "{r}");
}

#[test]
fn audit_ipc_clean_bridge_passes() {
    let r = t(
        AUDIT_IPC,
        json!({ "preloadCode": "contextBridge.exposeInMainWorld('api', {\n  getData: () => ipcRenderer.invoke('get-data'),\n  onUpdate: (cb) => {\n    const handler = (_e, d) => cb(d);\n    ipcRenderer.on('update', handler);\n    return () => ipcRenderer.removeListener('update', handler);\n  }\n});" }),
    );
    assert!(passed(&r), "{r}");
}

#[test]
fn audit_ipc_method_reference_exposure_is_critical() {
    let r = t(
        AUDIT_IPC,
        json!({ "preloadCode": "contextBridge.exposeInMainWorld('api', { send: ipcRenderer.send, invoke: ipcRenderer.invoke });" }),
    );
    assert!(r.contains("CRITICAL"), "{r}");
    assert!(r.contains("Raw ipcRenderer"));
}

#[test]
fn audit_ipc_https_literal_open_external_not_flagged() {
    let r = t(
        AUDIT_IPC,
        json!({ "mainCode": "shell.openExternal(\"https://example.com/docs\");" }),
    );
    assert!(!r.contains(UNVALIDATED), "{r}");
}

#[test]
fn audit_ipc_dynamic_open_external_flagged() {
    let r = t(
        AUDIT_IPC,
        json!({ "mainCode": "function open(url) { shell.openExternal(url); }" }),
    );
    assert!(r.contains(UNVALIDATED), "{r}");
}

#[test]
fn audit_ipc_non_https_open_external_flagged() {
    let r = t(
        AUDIT_IPC,
        json!({ "mainCode": "shell.openExternal(\"file:///etc/passwd\");" }),
    );
    assert!(r.contains(UNVALIDATED), "{r}");
}

#[test]
fn audit_ipc_interpolated_template_open_external_flagged() {
    let r = t(
        AUDIT_IPC,
        json!({ "mainCode": "shell.openExternal(`https://example.com/${userInput}`);" }),
    );
    assert!(r.contains(UNVALIDATED), "{r}");
}

#[test]
fn audit_ipc_sender_send_is_not_validation() {
    let r = t(
        AUDIT_IPC,
        json!({ "mainCode": "ipcMain.on(\"x\", (event, msg) => { event.sender.send(\"reply\", msg); });" }),
    );
    assert!(r.contains("IPC handlers without sender validation"), "{r}");
}

#[test]
fn audit_ipc_empty_input_message() {
    assert!(t(AUDIT_IPC, json!({})).contains("Please provide at least one"));
}

#[test]
fn audit_ipc_listener_without_cleanup_is_low() {
    let r = t(
        AUDIT_IPC,
        json!({ "preloadCode": "ipcRenderer.on('update', (e, data) => { console.log(data); });" }),
    );
    assert!(
        js::compile("without cleanup|memory leak", "i").is_match(&r),
        "{r}"
    );
    assert!(r.contains("LOW"), "{r}");
}

#[test]
fn audit_ipc_window_comparison_is_not_assignment() {
    let r = t(
        AUDIT_IPC,
        json!({ "preloadCode": "if (typeof window.api === \"undefined\") { /* set up */ }" }),
    );
    assert!(
        !js::compile("Direct window property assignment", "i").is_match(&r),
        "{r}"
    );
}

#[test]
fn audit_ipc_commented_raw_exposure_not_flagged() {
    let r = t(
        AUDIT_IPC,
        json!({ "preloadCode": "// Bad example -- never do this:\n// contextBridge.exposeInMainWorld('api', { ipcRenderer })\nconst api = { getData: () => ipcRenderer.invoke('get-data') };\ncontextBridge.exposeInMainWorld('api', api);" }),
    );
    assert!(passed(&r), "{r}");
}

#[test]
fn audit_ipc_commented_renderer_import_not_flagged() {
    let r = t(
        AUDIT_IPC,
        json!({ "rendererCode": "// import { ipcRenderer } from 'electron'\nwindow.api.doThing();" }),
    );
    assert!(passed(&r), "{r}");
}

// ── electron_generate_window_manager ──

const WM: &str = "electron_generate_window_manager";

#[test]
fn wm_class_with_configs() {
    let r = t(
        WM,
        json!({ "windows": [
        { "id": "main", "title": "Main", "width": 1200, "height": 800 },
        { "id": "settings", "title": "Settings", "type": "modal" }
    ] }),
    );
    for s in [
        "class WindowManager",
        "\"main\"",
        "\"settings\"",
        "modal: true",
        "saveWindowState",
    ] {
        assert!(r.contains(s), "{s}");
    }
}

#[test]
fn wm_no_persistence_when_disabled() {
    let r = t(
        WM,
        json!({ "windows": [{ "id": "main", "title": "Main" }], "persistState": false }),
    );
    assert!(r.contains("class WindowManager"));
    assert!(!r.contains("saveWindowState"));
}

#[test]
fn wm_modal_parent_resolved_at_create_time() {
    let r = t(
        WM,
        json!({ "windows": [{ "id": "main", "title": "Main" }, { "id": "settings", "title": "Settings", "type": "modal" }] }),
    );
    assert!(!m(r#"parent:\s*this\.windows\.get\(['"]main['"]\)"#, &r));
    assert!(m(
        r#"if \(config\.modal[\s\S]*?this\.windows\.get\(['"]main['"]\)"#,
        &r
    ));
}

#[test]
fn wm_modal_parent_is_first_non_modal() {
    let r = t(
        WM,
        json!({ "windows": [{ "id": "dashboard", "title": "Dashboard" }, { "id": "preferences", "title": "Preferences", "type": "modal" }] }),
    );
    assert!(m(r#"this\.windows\.get\(['"]dashboard['"]\)"#, &r), "{r}");
    assert!(!m(r#"this\.windows\.get\(['"]main['"]\)"#, &r), "{r}");
}

#[test]
fn wm_all_modal_has_no_parent_lookup() {
    let r = t(
        WM,
        json!({ "windows": [{ "id": "dialog-a", "title": "A", "type": "modal" }, { "id": "dialog-b", "title": "B", "type": "modal" }] }),
    );
    assert!(r.contains("No non-modal window in the config"), "{r}");
    let after = r.split("createWindow(id: string)").nth(1).unwrap_or("");
    assert!(!m(r#"this\.windows\.get\(['"][^'"]+['"]\)"#, after), "{r}");
}

#[test]
fn wm_title_is_json_escaped() {
    let r = t(
        WM,
        json!({ "windows": [{ "id": "main", "title": "My \"Quoted\" \\App\nNewline" }] }),
    );
    assert!(
        m(r#"title:\s*"My \\"Quoted\\" \\\\App\\nNewline""#, &r),
        "{r}"
    );
}

#[test]
fn wm_simple_title_round_trips() {
    let r = t(
        WM,
        json!({ "windows": [{ "id": "main", "title": "Main" }] }),
    );
    assert!(m(r#"title:\s*"Main","#, &r), "{r}");
}

#[test]
fn wm_title_with_unicode_line_terminators() {
    // The Node test compiles the configs object with `new Function`. Without a
    // JS engine, check the title is emitted exactly as JSON.stringify does
    // (U+2028/U+2029 stay raw, which ES2019 allows in string literals).
    let r = t(
        WM,
        json!({ "windows": [{ "id": "main", "title": "A\u{2028}B\u{2029}C" }] }),
    );
    assert!(
        capture(r"private configs:[^=]*=\s*\{([\s\S]*?)\n\s*\};", &r).is_some(),
        "{r}"
    );
    assert!(r.contains("title: \"A\u{2028}B\u{2029}C\","), "{r}");
}

#[test]
fn wm_rejects_unsafe_ids() {
    for id in [
        "a\"; evil(); //",
        "main'",
        "a\\b",
        "a\nb",
        "with space",
        "1starts-with-digit",
        "-leading-dash",
    ] {
        assert!(
            !valid(WM, json!({ "windows": [{ "id": id, "title": "X" }] })),
            "{id:?}"
        );
    }
    for id in [
        "main",
        "settings",
        "about",
        "dialog-a",
        "_internal",
        "Window2",
    ] {
        assert!(
            valid(WM, json!({ "windows": [{ "id": id, "title": "X" }] })),
            "{id:?}"
        );
    }
}

#[test]
fn wm_rejects_unsafe_urls() {
    for url in [
        "/foo\"; evil(); //",
        "/foo`; evil(); //",
        "/${process.env.SECRET}",
        "/foo\\nstuff",
        "/foo\\bar",
    ] {
        assert!(
            !valid(
                WM,
                json!({ "windows": [{ "id": "main", "title": "X", "url": url }] })
            ),
            "{url:?}"
        );
    }
    for url in [
        "/",
        "/index.html",
        "/settings.html?foo=bar",
        "/index.html#/settings",
        "/p/123",
    ] {
        assert!(
            valid(
                WM,
                json!({ "windows": [{ "id": "main", "title": "X", "url": url }] })
            ),
            "{url:?}"
        );
    }
}

// ── electron_explain_process_model ──

const PM: &str = "electron_explain_process_model";

#[test]
fn process_model_every_topic_is_substantial() {
    for topic in [
        "overview",
        "main-process",
        "renderer-process",
        "preload-scripts",
        "context-isolation",
        "sandbox",
        "utility-process",
        "ipc-patterns",
    ] {
        let r = t(PM, json!({ "topic": topic }));
        assert!(r.chars().count() > 200, "{topic}");
    }
}

#[test]
fn process_model_sandbox_globals_follow_v45() {
    for topic in ["preload-scripts", "sandbox"] {
        let current = t(PM, json!({ "topic": topic }));
        assert!(m("[Ss]ince Electron 45", &current), "{topic}");
        assert!(!m(r"Basic Node\.js: `Buffer`", &current), "{topic}");
        assert!(
            !js::compile(r"^- `Buffer`, timers$", "m").is_match(&current),
            "{topic}"
        );
        let older = t(PM, json!({ "topic": topic, "electronVersion": "44" }));
        assert!(older.contains("`Buffer`"), "{topic}");
        assert!(older.contains("removed in Electron 45"), "{topic}");
    }
}

// ── electron_audit_security ──

const AUDIT: &str = "electron_audit_security";

fn audit(args: Value) -> String {
    t(AUDIT, args)
}

#[test]
fn audit_safe_bridge_does_not_fire_10() {
    let r = audit(
        json!({ "preloadCode": "contextBridge.exposeInMainWorld('api', { getData: () => ipcRenderer.invoke('d') });\nconst debug = { contextBridge, ipcRenderer };" }),
    );
    assert!(!r.contains("Do not expose ipcRenderer directly"), "{r}");
}

#[test]
fn audit_detects_node_integration() {
    let r =
        audit(json!({ "browserWindowConfig": "{ webPreferences: { nodeIntegration: true } }" }));
    assert!(r.contains("FAIL"));
    assert!(r.contains("nodeIntegration"));
}

#[test]
fn audit_clean_config_passes() {
    assert!(audit(json!({ "browserWindowConfig": "{ webPreferences: { contextIsolation: true, sandbox: true } }" })).contains("PASS"));
}

#[test]
fn audit_unsafe_inline_csp_warns() {
    let r = audit(
        json!({ "htmlContent": "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'self'; script-src 'self' 'unsafe-inline'\">" }),
    );
    assert_eq!(status_of(&r, 6).as_deref(), Some("WARN"), "{r}");
    assert!(r.contains("unsafe-inline"));
}

#[test]
fn audit_supported_version_window() {
    let old =
        audit(json!({ "packageJson": "{ \"devDependencies\": { \"electron\": \"^20.0.0\" } }" }));
    assert_eq!(status_of(&old, 13).as_deref(), Some("WARN"), "{old}");
    let cur =
        audit(json!({ "packageJson": "{ \"devDependencies\": { \"electron\": \"^45.0.0\" } }" }));
    assert_eq!(status_of(&cur, 13).as_deref(), Some("PASS"), "{cur}");
}

#[test]
fn audit_unparseable_version_falls_back_to_stable() {
    let r = audit(
        json!({ "packageJson": "{ \"devDependencies\": { \"electron\": \"^45.0.0\" } }", "electronVersion": "not a number" }),
    );
    assert!(!r.contains("NaN"), "{r}");
    assert_eq!(status_of(&r, 13).as_deref(), Some("PASS"));
}

#[test]
fn audit_http_load_url_fails_1() {
    let r = audit(json!({ "mainCode": "win.loadURL(\"http://example.com/app\");" }));
    assert_eq!(status_of(&r, 1).as_deref(), Some("FAIL"), "{r}");
}

#[test]
fn audit_dynamic_open_external_warns_14() {
    let r = audit(json!({ "mainCode": "function open(url) { shell.openExternal(url); }" }));
    assert_eq!(status_of(&r, 14).as_deref(), Some("WARN"), "{r}");
}

#[test]
fn audit_https_literal_open_external_passes_14() {
    let r = audit(json!({ "mainCode": "shell.openExternal(\"https://example.com/docs\");" }));
    assert_eq!(status_of(&r, 14).as_deref(), Some("PASS"), "{r}");
}

#[test]
fn audit_file_protocol_warns_15() {
    let r = audit(json!({ "mainCode": "mainWindow.loadURL(\"file:///path/to/index.html\");" }));
    assert_eq!(status_of(&r, 15).as_deref(), Some("WARN"), "{r}");
}

#[test]
fn audit_webview_warns_16() {
    let r = audit(
        json!({ "htmlContent": "<html><body><webview src=\"https://example.com\"></webview></body></html>" }),
    );
    assert_eq!(status_of(&r, 16).as_deref(), Some("WARN"), "{r}");
}

#[test]
fn audit_missing_will_navigate_warns_17() {
    let r = audit(
        json!({ "mainCode": "const win = new BrowserWindow({});\nwin.loadURL(\"https://example.com\");" }),
    );
    assert_eq!(status_of(&r, 17).as_deref(), Some("WARN"), "{r}");
}

#[test]
fn audit_missing_window_open_handler_warns_18() {
    let r = audit(
        json!({ "mainCode": "const win = new BrowserWindow({});\nwin.loadURL(\"https://example.com\");" }),
    );
    assert_eq!(status_of(&r, 18).as_deref(), Some("WARN"), "{r}");
}

#[test]
fn audit_unvalidated_sender_warns_19() {
    let r = audit(
        json!({ "mainCode": "ipcMain.handle(\"read-file\", async (event, path) => { return fs.readFileSync(path); });" }),
    );
    assert_eq!(status_of(&r, 19).as_deref(), Some("WARN"), "{r}");
}

#[test]
fn audit_sender_frame_passes_19() {
    let r = audit(
        json!({ "mainCode": "ipcMain.handle(\"x\", (event) => { const u = new URL(event.senderFrame.url); });" }),
    );
    assert_eq!(status_of(&r, 19).as_deref(), Some("PASS"), "{r}");
}

#[test]
fn audit_sender_send_warns_19() {
    let r = audit(
        json!({ "mainCode": "ipcMain.on(\"x\", (event, msg) => { event.sender.send(\"reply\", msg); });" }),
    );
    assert_eq!(status_of(&r, 19).as_deref(), Some("WARN"), "{r}");
}

#[test]
fn audit_sender_get_url_passes_19() {
    let r = audit(
        json!({ "mainCode": "ipcMain.handle(\"x\", (event) => { const url = event.sender.getURL(); if (!url.startsWith(\"file://\")) throw 0; });" }),
    );
    assert_eq!(status_of(&r, 19).as_deref(), Some("PASS"), "{r}");
}

#[test]
fn audit_sender_frame_url_path_warns_19() {
    let r = audit(
        json!({ "mainCode": "ipcMain.handle(\"x\", (event) => { return event.senderFrame.urlPath; });" }),
    );
    assert_eq!(status_of(&r, 19).as_deref(), Some("WARN"), "{r}");
}

#[test]
fn audit_session_csp_passes_6() {
    let r = audit(
        json!({ "mainCode": "session.defaultSession.webRequest.onHeadersReceived((details, callback) => {\n  callback({\n    responseHeaders: {\n      ...details.responseHeaders,\n      \"Content-Security-Policy\": [\"default-src 'self'\"],\n    },\n  });\n});" }),
    );
    assert_eq!(status_of(&r, 6).as_deref(), Some("PASS"), "{r}");
}

#[test]
fn audit_skips_6_without_csp_signal() {
    let r = audit(json!({ "mainCode": "win.loadURL(\"https://example.com\");" }));
    assert_eq!(status_of(&r, 6), None, "{r}");
}

#[test]
fn audit_footer_notes_blind_spots() {
    let r =
        audit(json!({ "browserWindowConfig": "{ webPreferences: { contextIsolation: true } }" }));
    assert!(
        js::compile("not covered by static analysis", "i").is_match(&r),
        "{r}"
    );
}

#[test]
fn audit_loopback_hosts_pass_1() {
    for code in [
        "win.loadURL(\"http://localhost:5173\");",
        "win.loadURL(\"http://[::1]:5173\");",
        "win.loadURL(\"http://0.0.0.0:5173\");",
    ] {
        let r = audit(json!({ "mainCode": code }));
        assert_eq!(status_of(&r, 1).as_deref(), Some("PASS"), "{code}\n{r}");
    }
}

#[test]
fn audit_non_loopback_still_fails_1_with_localhost_present() {
    let r = audit(
        json!({ "mainCode": "win.loadURL(\"http://example.com\");\nconst dev = \"http://localhost:5173\";" }),
    );
    assert_eq!(status_of(&r, 1).as_deref(), Some("FAIL"), "{r}");
}

#[test]
fn audit_web_preferences_checks() {
    let cases = [
        ("{ webPreferences: { webSecurity: false } }", 5, "FAIL"),
        (
            "{ webPreferences: { allowRunningInsecureContent: true } }",
            7,
            "FAIL",
        ),
        (
            "{ webPreferences: { experimentalFeatures: true } }",
            8,
            "WARN",
        ),
        (
            "{ webPreferences: { enableBlinkFeatures: \"CSSContainerQueries\" } }",
            9,
            "WARN",
        ),
    ];
    for (cfg, id, want) in cases {
        let r = audit(json!({ "browserWindowConfig": cfg }));
        assert_eq!(status_of(&r, id).as_deref(), Some(want), "{cfg}\n{r}");
    }
}

#[test]
fn audit_window_assignment_fails_11() {
    let r = audit(json!({ "preloadCode": "window.api = { read: () => {} };" }));
    assert_eq!(status_of(&r, 11).as_deref(), Some("FAIL"), "{r}");
}

#[test]
fn audit_window_comparison_skips_11() {
    let r = audit(json!({ "preloadCode": "if (typeof window.api === \"undefined\") {}" }));
    assert_eq!(status_of(&r, 11), None, "{r}");
}

#[test]
fn audit_electron_remote_warns_12() {
    let r = audit(json!({ "preloadCode": "const remote = require('@electron/remote');" }));
    assert_eq!(status_of(&r, 12).as_deref(), Some("WARN"), "{r}");
}

#[test]
fn audit_unsafe_eval_only_csp_warns_6() {
    let r = audit(
        json!({ "htmlContent": "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'self'; script-src 'self' 'unsafe-eval'\">" }),
    );
    assert_eq!(status_of(&r, 6).as_deref(), Some("WARN"), "{r}");
    assert!(r.contains("unsafe-eval"));
}

// ── electron_configure_fuses ──

const FUSES: &str = "electron_configure_fuses";

#[test]
fn fuses_recommended() {
    let r = t(FUSES, json!({ "level": "recommended" }));
    assert!(r.contains("@electron/fuses"));
    assert!(r.contains("RunAsNode]: false"));
    assert!(r.contains("EnableCookieEncryption]: true"));
}

#[test]
fn fuses_custom_overrides() {
    let r = t(
        FUSES,
        json!({ "level": "custom", "customFuses": { "runAsNode": true, "cookieEncryption": false } }),
    );
    assert!(r.contains("RunAsNode]: true"));
    assert!(r.contains("EnableCookieEncryption]: false"));
}

#[test]
fn fuses_strict_matches_recommended_values() {
    let rec = t(FUSES, json!({ "level": "recommended" }));
    let strict = t(FUSES, json!({ "level": "strict" }));
    assert!(strict.contains("(strict)"));
    let lines = |s: &str| -> Vec<String> {
        js::compile(r"FuseV1Options\.\w+\]:\s*\w+", "")
            .find_iter(s)
            .take(16)
            .map(|m| m.as_str().to_string())
            .collect()
    };
    assert_eq!(lines(&strict), lines(&rec));
}

// ── electron_configure_csp ──

const CSP: &str = "electron_configure_csp";

fn dev_csp(r: &str) -> String {
    capture(r"## Development CSP\n\n```\n([\s\S]*?)\n```", r).expect("dev CSP block")
}

#[test]
fn csp_rejects_directive_injection() {
    for bad in [
        "https://x; script-src *",
        "https://a b",
        "https://x\"",
        "'unsafe-inline'",
    ] {
        assert!(
            !valid(CSP, json!({ "externalConnections": [bad] })),
            "{bad:?}"
        );
    }
    assert!(valid(
        CSP,
        json!({ "externalConnections": ["https://api.example.com"] })
    ));
}

#[test]
fn csp_default() {
    let r = t(CSP, json!({}));
    assert!(r.contains("Content-Security-Policy") || r.contains("content-security-policy"));
    assert!(r.contains("default-src 'self'"));
    assert!(r.contains("frame-ancestors 'none'"));
}

#[test]
fn csp_needs_eval_warns() {
    let r = t(CSP, json!({ "needsEval": true }));
    assert!(r.contains("unsafe-eval"));
    assert!(r.contains("Warning") || r.contains("XSS"));
}

#[test]
fn csp_vite_allows_localhost_ws() {
    assert!(t(CSP, json!({ "bundler": "vite" })).contains("ws://localhost"));
}

#[test]
fn csp_external_connections() {
    assert!(
        t(
            CSP,
            json!({ "externalConnections": ["https://api.example.com"] })
        )
        .contains("https://api.example.com")
    );
}

#[test]
fn csp_honors_no_inline_styles() {
    let dev = dev_csp(&t(
        CSP,
        json!({ "needsInlineStyles": false, "bundler": "none" }),
    ));
    assert!(!m(r"style-src[^;]*'unsafe-inline'", &dev), "{dev}");
}

#[test]
fn csp_vite_keeps_inline_styles() {
    let dev = dev_csp(&t(CSP, json!({ "bundler": "vite" })));
    assert!(m(r"style-src[^;]*'unsafe-inline'", &dev), "{dev}");
}

#[test]
fn csp_webpack_uses_unsafe_eval() {
    let dev = dev_csp(&t(CSP, json!({ "bundler": "webpack" })));
    assert!(m(r"script-src[^;]*'unsafe-eval'", &dev), "{dev}");
    assert!(dev.contains("ws://localhost"));
}

// ── electron_lint_security ──

const LINT: &str = "electron_lint_security";

fn lint(code: &str, file_type: &str) -> String {
    t(LINT, json!({ "code": code, "fileType": file_type }))
}

#[test]
fn lint_eval_is_high() {
    let r = lint("function run(input) { return eval(input); }", "main");
    assert!(r.contains("HIGH"));
    assert!(r.contains("eval()"));
}

#[test]
fn lint_renderer_electron_import_is_critical() {
    assert!(lint("import { ipcRenderer } from 'electron';", "renderer").contains("CRITICAL"));
}

#[test]
fn lint_clean_code() {
    let r = lint("function add(a, b) { return a + b; }", "main");
    assert!(r.contains("CLEAN") || r.contains("No security issues"));
}

#[test]
fn lint_eval_in_comment_or_string_not_flagged() {
    let r = lint(
        "// We deliberately avoid eval() here for safety.\nfunction add(a, b) { return a + b; }",
        "main",
    );
    assert!(!r.contains("eval()"), "{r}");
    let r = lint(
        "const help = \"Don't use eval() unless you know what you're doing\";",
        "main",
    );
    assert!(!r.contains("eval()"), "{r}");
}

#[test]
fn lint_https_literal_open_external_not_flagged() {
    let r = lint(
        "import { shell } from \"electron\";\nshell.openExternal(\"https://example.com/docs\");",
        "main",
    );
    assert!(
        !r.contains("shell.openExternal without URL validation"),
        "{r}"
    );
}

#[test]
fn lint_dynamic_open_external_flagged_despite_unrelated_check() {
    let r = lint(
        "function safe(p) { return p.startsWith('https://'); }\nshell.openExternal(unsafeUrl);",
        "main",
    );
    assert!(
        r.contains("shell.openExternal without URL validation"),
        "{r}"
    );
}

#[test]
fn lint_schema_caps_code_size() {
    assert!(!valid(
        LINT,
        json!({ "code": "a".repeat(500_001), "fileType": "main" })
    ));
}

#[test]
fn lint_large_benign_input_is_fast() {
    let big = "// safe comment\n".repeat(30_000);
    let start = std::time::Instant::now();
    let r = lint(&big, "main");
    let elapsed = start.elapsed();
    assert!(elapsed.as_millis() < 1000, "scan took {elapsed:?}");
    assert!(!r.is_empty());
}

#[test]
fn lint_preload_points_at_ipc_audit() {
    let r = lint("const safe = 1;", "preload");
    assert!(r.contains("CLEAN"));
    assert!(r.contains("electron_audit_ipc_security"), "{r}");
    let r = lint(
        "contextBridge.exposeInMainWorld('electron', require('electron'));",
        "preload",
    );
    assert!(r.contains("CRITICAL"));
    assert!(r.contains("electron_audit_ipc_security"), "{r}");
}

#[test]
fn lint_main_has_no_preload_footer() {
    assert!(!lint("function safe() {}", "main").contains("electron_audit_ipc_security"));
}

#[test]
fn lint_type_only_browser_window_not_flagged() {
    let r = lint(
        "import type { BrowserWindow } from \"electron\";\nexport function f(_w: BrowserWindow) {}",
        "main",
    );
    assert!(!r.contains("No will-navigate handler"), "{r}");
    assert!(!r.contains("No setWindowOpenHandler"), "{r}");
}

#[test]
fn lint_constructed_window_flagged() {
    let r = lint(
        "const win = new BrowserWindow({});\nwin.loadURL(\"https://example.com\");",
        "main",
    );
    assert!(r.contains("No will-navigate handler"));
    assert!(r.contains("No setWindowOpenHandler"));
}

#[test]
fn lint_inner_html_is_universal() {
    for (code, ft) in [
        (
            "function render(el, userInput) { el.innerHTML = userInput; }",
            "main",
        ),
        (
            "document.getElementById('out').innerHTML = data;",
            "renderer",
        ),
        (
            "const App = () => <div dangerouslySetInnerHTML={{ __html: userHtml }} />;",
            "preload",
        ),
    ] {
        let r = lint(code, ft);
        assert!(r.contains("HIGH"), "{ft}: {r}");
        assert!(
            r.contains("innerHTML / dangerouslySetInnerHTML"),
            "{ft}: {r}"
        );
    }
}

#[test]
fn lint_inner_html_in_comment_or_string_not_flagged() {
    let r = lint(
        "// never do el.innerHTML = x\nconst note = \"el.innerHTML = x is unsafe\";\nfunction add(a, b) { return a + b; }",
        "main",
    );
    assert!(
        r.contains("CLEAN") || r.contains("No security issues"),
        "{r}"
    );
    assert!(!r.contains("innerHTML / dangerouslySetInnerHTML"), "{r}");
}

#[test]
fn lint_renderer_require_electron_is_critical() {
    let r = lint("const { ipcRenderer } = require('electron');", "renderer");
    assert!(r.contains("CRITICAL"));
    assert!(r.contains("Direct electron import in renderer"), "{r}");
}

#[test]
fn lint_renderer_node_modules_are_critical() {
    for code in [
        "const { exec } = require('child_process');",
        "const fs = require('fs');",
    ] {
        let r = lint(code, "renderer");
        assert!(r.contains("CRITICAL"), "{r}");
        assert!(r.contains("Node.js module import in renderer"), "{r}");
    }
}

#[test]
fn lint_renderer_two_criticals() {
    let r = lint(
        "import { ipcRenderer } from 'electron';\nconst cp = require('child_process');",
        "renderer",
    );
    assert!(r.contains("Direct electron import in renderer"));
    assert!(r.contains("Node.js module import in renderer"));
    assert!(r.contains("CRITICAL ISSUES"));
    assert!(r.contains("Found 2 issue(s)"), "{r}");
}

#[test]
fn lint_renderer_checks_skip_main() {
    let r = lint(
        "const { app } = require('electron');\nfunction add(a, b) { return a + b; }",
        "main",
    );
    assert!(!r.contains("Direct electron import in renderer"));
    assert!(!r.contains("Node.js module import in renderer"));
}

// ── electron_diagnose_build_error ──

const DIAG: &str = "electron_diagnose_build_error";
const PACKAGED: &str = "Missing file or module in packaged app";

#[test]
fn diag_bare_squirrel_mentions_are_not_packaging() {
    for out in [
        "Error: Cannot find module 'squirrel-helpers'\nMODULE_NOT_FOUND",
        "squirrel-helpers: missing dependency\nMODULE_NOT_FOUND",
    ] {
        let r = t(
            DIAG,
            json!({ "errorOutput": out, "buildTool": "electron-builder" }),
        );
        assert!(!r.contains(PACKAGED), "{out}\n{r}");
    }
}

#[test]
fn diag_squirrel_path_is_packaging() {
    let r = t(
        DIAG,
        json!({ "errorOutput": "Error: Cannot find module 'foo'\nMODULE_NOT_FOUND\n   at C:\\Users\\me\\AppData\\Local\\myapp\\Squirrel.exe", "buildTool": "electron-builder", "platform": "win32" }),
    );
    assert!(r.contains(PACKAGED), "{r}");
}

#[test]
fn diag_macos_signing_identity() {
    let r = t(
        DIAG,
        json!({ "errorOutput": "Error: Code signing failed -- no signing identity found for Developer ID Application", "buildTool": "electron-builder", "platform": "darwin" }),
    );
    assert!(r.contains("code signing") || r.contains("signing identity"));
    assert!(r.contains("security find-identity") || r.contains("identity"));
}

#[test]
fn diag_unrecognized_falls_back() {
    let r = t(
        DIAG,
        json!({ "errorOutput": "Something completely unexpected happened during build" }),
    );
    assert!(r.contains("Unrecognized") || r.contains("troubleshooting"));
}

#[test]
fn diag_bare_module_not_found_is_not_packaging() {
    let r = t(
        DIAG,
        json!({ "errorOutput": "Error: Cannot find module 'some-dev-dependency'\nMODULE_NOT_FOUND" }),
    );
    assert!(!r.contains(PACKAGED), "{r}");
}

#[test]
fn diag_packaged_paths() {
    for out in [
        "ENOENT: no such file or directory, open '/Applications/MyApp.app/Contents/Resources/app.asar/foo.js'",
        "Error: Cannot find module 'foo'\n  at C:\\Users\\user\\AppData\\Local\\MyApp\\app-1.0.0\\resources\\app.asar\\index.js",
        "Squirrel: failed to launch app: cannot find module 'foo'",
        "Error: Cannot find module 'foo'\n  at /opt/MyApp/resources/app.asar/index.js",
        "Error: Cannot find module 'foo'\n  at /snap/myapp/current/resources/app.asar/index.js",
        "Error: Cannot find module 'foo'\n  at /tmp/.mount_MyAppABCDEF/resources/app.asar/index.js",
    ] {
        let r = t(DIAG, json!({ "errorOutput": out }));
        assert!(r.contains(PACKAGED), "{out}\n{r}");
    }
}

#[test]
fn diag_platform_scoping() {
    let out = "Error: signtool.exe failed\nerrSecInternalComponent -- signing identity not found\nnotarytool: Apple notarization failed";
    let win = t(
        DIAG,
        json!({ "errorOutput": out, "platform": "win32", "buildTool": "electron-builder" }),
    );
    assert!(win.contains("Scoped to platform: **win32**"));
    assert!(win.contains("Windows code signing"));
    assert!(!win.contains("macOS code signing identity"));
    assert!(!win.contains("macOS notarization failed"));
    let all = t(DIAG, json!({ "errorOutput": out }));
    assert!(all.contains("macOS code signing identity"));
    assert!(all.contains("macOS notarization failed"));
}

#[test]
fn diag_native_build_tools() {
    let r = t(
        DIAG,
        json!({ "errorOutput": "node-gyp ERR! find Python\ngyp ERR! find VS\nMSBuild error: cannot find C++ compiler", "buildTool": "electron-builder", "platform": "win32" }),
    );
    assert!(
        r.contains("Native module build tool missing") || r.contains("build tool"),
        "{r}"
    );
}

#[test]
fn diag_node_module_version() {
    let r = t(
        DIAG,
        json!({ "errorOutput": "Error: NODE_MODULE_VERSION mismatch -- module was compiled against a different Node.js version. Try electron-rebuild." }),
    );
    assert!(
        js::compile(r"version mismatch|@electron/rebuild|electron-rebuild", "i").is_match(&r),
        "{r}"
    );
}

#[test]
fn diag_permission() {
    let r = t(
        DIAG,
        json!({ "errorOutput": "Error: EPERM: operation not permitted, open 'C:\\\\dist\\\\app.exe'" }),
    );
    assert!(r.contains("Permission denied"), "{r}");
}

#[test]
fn diag_icon() {
    let r = t(
        DIAG,
        json!({ "errorOutput": "Error: icon not found at assets/icon.ico" }),
    );
    assert!(js::compile("App icon error|icon", "i").is_match(&r), "{r}");
}

// ── electron_configure_auto_update ──

const UPDATE: &str = "electron_configure_auto_update";

#[test]
fn update_json_escapes_owner() {
    let r = t(
        UPDATE,
        json!({ "provider": "github", "githubOwner": "a\"b", "githubRepo": "ok" }),
    );
    assert!(r.contains(&js::json_str("a\"b")), "{r}");
}

#[test]
fn update_github() {
    let r = t(
        UPDATE,
        json!({ "provider": "github", "githubOwner": "example-org", "githubRepo": "my-app" }),
    );
    for s in [
        "electron-updater",
        "example-org",
        "my-app",
        "\"provider\": \"github\"",
    ] {
        assert!(r.contains(s), "{s}");
    }
}

#[test]
fn update_manual_download() {
    let r = t(
        UPDATE,
        json!({ "provider": "github", "autoDownload": false }),
    );
    assert!(r.contains("autoDownload = false"));
    assert!(r.contains("update-download"));
}

#[test]
fn update_s3() {
    let r = t(
        UPDATE,
        json!({ "provider": "s3", "s3Bucket": "my-releases" }),
    );
    assert!(r.contains("my-releases"));
    assert!(r.contains("\"provider\": \"s3\""));
}

#[test]
fn update_generic() {
    let r = t(
        UPDATE,
        json!({ "provider": "generic", "genericUrl": "https://updates.example.com" }),
    );
    assert!(r.contains("\"provider\": \"generic\""));
    assert!(r.contains("https://updates.example.com"));
}

// ── electron_configure_deep_linking ──

const DEEP: &str = "electron_configure_deep_linking";

fn deep_main(r: &str) -> String {
    capture(r"## Main Process\n\n```typescript\n([\s\S]*?)\n```", r).expect("main process block")
}

#[test]
fn deep_registers_protocol() {
    let r = t(DEEP, json!({ "protocol": "myapp" }));
    for s in [
        "myapp",
        "setAsDefaultProtocolClient",
        "open-url",
        "CFBundleURLSchemes",
    ] {
        assert!(r.contains(s), "{s}");
    }
}

#[test]
fn deep_routes() {
    let r = t(
        DEEP,
        json!({ "protocol": "myapp", "routes": [
        { "path": "/settings", "description": "Open settings" },
        { "path": "/file/*", "description": "Open a file" }
    ] }),
    );
    assert!(r.contains("/settings"));
    assert!(r.contains("Open settings"));
}

#[test]
fn deep_imports_node_path() {
    let main = deep_main(&t(DEEP, json!({ "protocol": "myapp" })));
    assert!(main.contains("path.resolve"));
    assert!(
        m(
            r#"import\s+\*\s+as\s+path\s+from\s+["']node:path["']"#,
            &main
        ),
        "{main}"
    );
}

#[test]
fn deep_shows_launch_handler_in_when_ready() {
    let r = t(DEEP, json!({ "protocol": "myapp" }));
    assert!(m(r"handleDeepLinkOnLaunch\(\)", &r));
    assert!(m(r"whenReady[\s\S]*handleDeepLinkOnLaunch", &r));
}

#[test]
fn deep_normalizes_path() {
    let main = deep_main(&t(DEEP, json!({ "protocol": "myapp" })));
    assert!(
        m(r"host\s*\?\s*`/\$\{host\}\$\{rawPath\}`", &main),
        "{main}"
    );
    assert!(m(r#"send\("deep-link",\s*\{\s*path:\s*linkPath,"#, &main));
}

// ── electron_scaffold_project ──

const SCAFFOLD: &str = "electron_scaffold_project";

#[test]
fn scaffold_rejects_unsafe_names() {
    for name in ["my app", "a; rm -rf ~", "Foo", "a\"b", "a`b"] {
        assert!(!valid(SCAFFOLD, json!({ "name": name })), "{name:?}");
    }
    for name in ["my-app", "app_2", "a.b"] {
        assert!(valid(SCAFFOLD, json!({ "name": name })), "{name:?}");
    }
}

#[test]
fn scaffold_default() {
    let r = t(SCAFFOLD, json!({ "name": "my-app" }));
    assert!(r.contains("my-app"));
    assert!(r.contains("electron-vite") || r.contains("@quick-start/electron"));
    assert!(r.contains("contextIsolation: true"));
    assert!(r.contains("sandbox: true"));
}

#[test]
fn scaffold_tray() {
    let r = t(
        SCAFFOLD,
        json!({ "name": "tray-app", "features": ["tray"] }),
    );
    assert!(r.contains("Tray"));
    assert!(r.contains("Menu.buildFromTemplate"));
}

#[test]
fn scaffold_forge() {
    assert!(
        t(
            SCAFFOLD,
            json!({ "name": "forge-app", "buildTool": "electron-forge" })
        )
        .contains("electron-app")
    );
}

#[test]
fn scaffold_frameworks() {
    let vue = t(SCAFFOLD, json!({ "name": "vue-app", "framework": "vue" }));
    assert!(vue.contains("vue-app") && vue.contains(".vue"));
    assert!(
        t(
            SCAFFOLD,
            json!({ "name": "svelte-app", "framework": "svelte" })
        )
        .contains(".svelte")
    );
    let vanilla = t(
        SCAFFOLD,
        json!({ "name": "vanilla-app", "framework": "vanilla" }),
    );
    assert!(vanilla.contains("vanilla-app"));
    assert!(!vanilla.contains(".vue"));
    assert!(!vanilla.contains(".svelte"));
}

#[test]
fn scaffold_auto_update() {
    let r = t(
        SCAFFOLD,
        json!({ "name": "u-app", "features": ["auto-update"] }),
    );
    assert!(r.contains("electron-updater"));
    assert!(m(r"autoUpdater\.checkForUpdatesAndNotify", &r));
}

// ── electron_migrate_version ──

const MIGRATE: &str = "electron_migrate_version";

#[test]
fn migrate_28_to_45() {
    let r = t(
        MIGRATE,
        json!({ "currentVersion": 28, "targetVersion": 45 }),
    );
    for s in ["Migration", "Breaking Changes", "Summary"] {
        assert!(r.contains(s), "{s}");
    }
}

#[test]
fn migrate_rejects_backwards_range() {
    assert!(
        t(
            MIGRATE,
            json!({ "currentVersion": 30, "targetVersion": 28 })
        )
        .contains("higher")
    );
}

#[test]
fn migrate_covers_42_to_45() {
    let r = t(
        MIGRATE,
        json!({ "currentVersion": 41, "targetVersion": 45 }),
    );
    for v in [42, 43, 44, 45] {
        assert!(
            r.contains(&format!("## v{v} Breaking Changes")),
            "v{v} missing"
        );
    }
    assert!(m(
        r"\[HIGH\] The clipboard module is removed from renderer processes",
        &r
    ));
    assert!(m(r"\[HIGH\] Sandboxed preload scripts lose .*Buffer", &r));
    assert!(r.contains("display-capture"));
    assert!(m(
        r"macOS 12 \(Monterey\) support dropped in v44 -- minimum is now macOS 13 \(Ventura\)",
        &r
    ));
    assert!(r.contains("ia32"));
    assert!(r.contains("`clipboard (renderer process)` | Removed in v44"));
}

#[test]
fn migrate_target_range() {
    assert!(valid(
        MIGRATE,
        json!({ "currentVersion": 44, "targetVersion": 45 })
    ));
    assert!(!valid(
        MIGRATE,
        json!({ "currentVersion": 44, "targetVersion": 46 })
    ));
}

#[test]
fn migrate_macos_drop_at_33() {
    let r = t(
        MIGRATE,
        json!({ "currentVersion": 30, "targetVersion": 35 }),
    );
    assert!(r.contains("macOS"));
    assert!(r.contains("Catalina") || r.contains("10.15"));
}

// ── electron_check_deprecated_apis ──

const DEPRECATED: &str = "electron_check_deprecated_apis";

fn dep(code: &str, version: Option<i64>) -> String {
    match version {
        Some(v) => t(DEPRECATED, json!({ "code": code, "electronVersion": v })),
        None => t(DEPRECATED, json!({ "code": code })),
    }
}

#[test]
fn deprecated_browser_view() {
    let r = dep(
        "const view = new BrowserView({ webPreferences: {} });",
        Some(41),
    );
    assert!(r.contains("BrowserView"));
    assert!(r.contains("WebContentsView"));
}

#[test]
fn deprecated_send_to_removed() {
    let r = dep(
        "ipcRenderer.sendTo(webContentsId, 'channel', data);",
        Some(41),
    );
    assert!(r.contains("REMOVED"));
    assert!(r.contains("MessagePort") || r.contains("MessageChannel"));
}

#[test]
fn deprecated_clipboard_helpers() {
    let r = dep("const html = clipboard.readHTML();", Some(45));
    assert!(r.contains("clipboard format helpers"));
    assert!(r.contains("REMOVED in v44"));
    assert!(r.contains("ClipboardItem"));
}

#[test]
fn deprecated_safe_storage_from_45() {
    let code = "const enc = safeStorage.encryptString(secret);";
    let v45 = dep(code, Some(45));
    assert!(v45.contains("safeStorage synchronous methods"));
    assert!(v45.contains("Deprecated since v45"));
    assert!(dep(code, Some(44)).contains("CLEAN"));
}

#[test]
fn deprecated_named_image_array_form_only() {
    assert!(
        dep(
            "nativeImage.createFromNamedImage(name, [0, 1, -1]);",
            Some(42)
        )
        .contains("createFromNamedImage")
    );
    assert!(
        dep(
            "nativeImage.createFromNamedImage(name, { hslShift: [0, 1, -1] });",
            Some(45)
        )
        .contains("CLEAN")
    );
}

#[test]
fn deprecated_clean_code() {
    assert!(dep("const result = await ipcRenderer.invoke('get-data');", None).contains("CLEAN"));
}

#[test]
fn deprecated_respects_version() {
    assert!(dep("session.loadExtension('/path/to/extension');", Some(28)).contains("CLEAN"));
    assert!(
        dep("session.loadExtension('/path/to/extension');", Some(36))
            .contains("session.loadExtension")
    );
}

#[test]
fn deprecated_electron_remote() {
    let r = dep("const remote = require('@electron/remote');", Some(41));
    assert!(r.contains("@electron/remote"));
    assert!(r.contains("Explicit IPC") || r.contains("ipcMain"));
}

#[test]
fn deprecated_arm64_translation() {
    let r = dep(
        "if (app.runningUnderARM64Translation) { /* ... */ }",
        Some(41),
    );
    assert!(r.contains("runningUnderARM64Translation"));
    assert!(r.contains("REMOVED"));
    assert!(r.contains("runningUnderTranslation"));
}

#[test]
fn deprecated_repeated_calls_stay_consistent() {
    for _ in 0..2 {
        assert!(dep("const view = new BrowserView({});", Some(41)).contains("BrowserView"));
    }
    for _ in 0..3 {
        assert!(dep("ipcRenderer.sendTo(id, 'ch', data);", Some(41)).contains("REMOVED"));
    }
    assert!(dep("session.loadExtension('/ext');", Some(41)).contains("session.loadExtension"));
    assert!(dep("const view = new BrowserView({});", Some(41)).contains("BrowserView"));
}

// ── electron_audit_performance ──

const PERF: &str = "electron_audit_performance";

#[test]
fn perf_eager_heavy_import() {
    let r = t(
        PERF,
        json!({ "mainCode": "import sharp from \"sharp\";\napp.whenReady().then(() => {});" }),
    );
    assert!(r.contains("sharp"));
    assert!(r.contains("Eager") || r.contains("lazy"));
}

#[test]
fn perf_eager_ml_modules() {
    for module in [
        "onnxruntime-node",
        "@tensorflow/tfjs-node",
        "@napi-rs/canvas",
        "node-canvas-prebuilt",
    ] {
        let r = t(
            PERF,
            json!({ "mainCode": format!("import x from \"{module}\";\napp.whenReady().then(() => {{}});") }),
        );
        assert!(r.contains(module), "{module}\n{r}");
    }
}

#[test]
fn perf_sync_fs() {
    let r = t(
        PERF,
        json!({ "mainCode": "const data = fs.readFileSync(\"./config.json\", \"utf-8\");" }),
    );
    assert!(r.contains("Synchronous") || r.contains("sync"));
}

#[test]
fn perf_polyfills() {
    let r = t(
        PERF,
        json!({ "rendererCode": "import \"core-js/stable\";" }),
    );
    assert!(r.contains("core-js"));
    assert!(r.contains("polyfill") || r.contains("Polyfill"));
}

#[test]
fn perf_clean() {
    assert!(
        t(
            PERF,
            json!({ "mainCode": "app.whenReady().then(() => { createWindow(); });" })
        )
        .contains("CLEAN")
    );
}

#[test]
fn perf_forge_vite_plugin_counts_as_bundler() {
    let deps: Vec<String> = (0..25).map(|i| format!("\"pkg-{i}\": \"1.0.0\"")).collect();
    let pkg = format!(
        "{{ \"dependencies\": {{ {} }}, \"devDependencies\": {{ \"@electron-forge/plugin-vite\": \"^7.0.0\" }} }}",
        deps.join(",")
    );
    let r = t(PERF, json!({ "packageJson": pkg }));
    assert!(!r.contains("without apparent bundler"), "{r}");
}

#[test]
fn perf_empty_input() {
    let r = t(PERF, json!({}));
    assert!(r.contains("Please provide") || r.contains("at least one"));
}

#[test]
fn perf_lazy_loads_not_flagged() {
    for code in [
        "async function processImage() {\n  const sharp = require('sharp');\n  return sharp;\n}",
        "async function process() {\n  const sharp = await import('sharp');\n  return sharp;\n}",
    ] {
        let r = t(PERF, json!({ "mainCode": code }));
        assert!(!r.contains("Eager loading of heavy module: sharp"), "{r}");
    }
}

#[test]
fn perf_polyfill_in_comment_not_flagged() {
    let r = t(
        PERF,
        json!({ "rendererCode": "// We removed core-js because Electron doesn't need it\nconsole.log('hi');" }),
    );
    assert!(!r.contains("Unnecessary polyfill: core-js"), "{r}");
}

#[test]
fn perf_single_sync_finding() {
    let r = t(
        PERF,
        json!({ "mainCode": "const x = fs.readFileSync('a.txt');\nconst y = execSync('cmd');\nconst z = fs.writeFileSync('b.txt', 'c');" }),
    );
    let found: Vec<&str> = js::compile(r"Synchronous main-process operations:[^\n]*", "")
        .find_iter(&r)
        .map(|m| m.as_str())
        .collect();
    assert_eq!(found.len(), 1, "{r}");
    assert!(m(r"fs \*Sync calls", found[0]));
    assert!(m(r"child_process \*Sync", found[0]));
}

#[test]
fn perf_many_windows() {
    let r = t(
        PERF,
        json!({ "mainCode": "new BrowserWindow({});\nnew BrowserWindow({});\nnew BrowserWindow({});" }),
    );
    assert!(r.contains("3 BrowserWindow instances created"), "{r}");
}

#[test]
fn perf_heavy_preload() {
    let imports: Vec<String> = (0..11)
        .map(|i| format!("import m{i} from \"m{i}\";"))
        .collect();
    let r = t(PERF, json!({ "preloadCode": imports.join("\n") }));
    assert!(r.contains("Heavy preload script"), "{r}");
}

#[test]
fn perf_cdn_resources() {
    let r = t(
        PERF,
        json!({ "rendererCode": "const url = \"https://cdn.jsdelivr.net/npm/some-pkg/dist.js\";" }),
    );
    assert!(r.contains("CDN-loaded"), "{r}");
}

// ── electron_explain_concept ──

#[test]
fn concept_every_entry_has_content() {
    for concept in [
        "process-model",
        "context-isolation",
        "sandbox",
        "ipc",
        "asar",
        "fuses",
        "code-signing",
        "electron-forge-vs-electron-builder",
    ] {
        assert!(
            t("electron_explain_concept", json!({ "concept": concept }))
                .chars()
                .count()
                > 100,
            "{concept}"
        );
    }
}

// ── electron_knowledge_version ──

#[test]
fn knowledge_version_metadata() {
    let r = t("electron_knowledge_version", json!({}));
    for s in ["Last verified", "2026-11-29", "v45", "electronjs.org"] {
        assert!(r.contains(s), "{s}");
    }
}

#[test]
fn knowledge_version_supported_range() {
    let r = t("electron_knowledge_version", json!({}));
    assert!(m("v28\\s*[-\u{2013}]\\s*v45", &r), "{r}");
}

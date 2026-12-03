//! Runtime tools: launch, attach to and drive Electron apps over the Chrome
//! DevTools Protocol. Every runtime tool of the Node server is here: the lifecycle tools, the page
//! tools, `run_script`, the main-process and IPC tools, the prompts and the resources.

pub mod actions;
pub mod artifacts;
pub mod ax;
pub mod cdp;
pub mod main_proc;
pub mod main_tools;
pub mod network;
pub mod page;
pub mod page_tools;
pub mod paths;
pub mod process;
pub mod profile;
pub mod prompts;
pub mod repro;
pub mod resources;
pub mod script;
pub mod secrets;
pub mod targets;
pub mod tools;
pub mod util;

use crate::knowledge::js;
use serde_json::{Map, Value};
use std::sync::LazyLock;

/// What the Node server's `instructions` say about the runtime tools.
pub const RUNTIME_INSTRUCTIONS: &str = "Runtime tools control and inspect running Electron apps over Chrome DevTools Protocol. Start with doctor when the environment is unknown (Electron binary, DISPLAY, sandbox flags, free port sample). Preferred workflow: start_app (inspectMain:true if you will touch main) or find_apps/attach \u{2192} vision or snapshot \u{2192} get_console_messages(level=error) \u{2192} wait_for \u{2192} click_ax/type_ax or click/hover/type_text \u{2192} assert_ui. vision is the one-shot look (screenshot, page, console errors, network failures). snapshot is the accessibility tree. Use click_ax/type_ax when you have an accessible name; use CSS click/hover/drag/scroll/type_text otherwise. assert_ui returns pass:false with per-check detail. That is a failed check, not a tool error. For a failed request use get_network_log, then get_response_body with a finished requestId. network_stub fulfills or fails a urlPattern (* wildcard). export_har has no bodies. inspectMain on start_app opens a pinned --inspect port. These tools need it: evaluate_main, main_state, ipc_tap, get_ipc_log, webcontents_topology, open_deep_link, focus_window, set_window_bounds, get_clipboard, set_clipboard, get_downloads, set_permission. emulate_network sets offline, latency, and throughput. select_option sets a <select> by value or label. print_pdf writes the page to a PDF. get_downloads must be called before the download (or pass url to start one). It returns savePath. delete_cookie removes a cookie set with set_cookie. file:// pages need an http(s) url or domain for cookies. screenshot/save_screenshot accept selector to clip an element. resume after pause or later screenshots fail. stop_app kills an owned app and only detaches an attached one, then drops the processId. Read electron://server for package version, uptime, and capability counts without calling a tool. Read electron://artifacts for exported screenshots, traces, heap snapshots, and HAR files.";

/// The initialize `instructions`: runtime guidance, then the knowledge tools'.
pub static INSTRUCTIONS: LazyLock<String> = LazyLock::new(|| {
    format!(
        "{RUNTIME_INSTRUCTIONS}\n\nKnowledge tools (electron_* prefix) never touch a running app.\n{}",
        crate::knowledge::SERVER_INSTRUCTIONS
    )
});

/// Tool definitions, kept identical to what the Node server lists.
pub static TOOLS: LazyLock<Vec<Value>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../runtime-tools.json"))
        .expect("runtime-tools.json is valid JSON")
});

/// Validate the arguments against the tool's schema, then run it.
/// `None` when `name` is not a runtime tool.
pub async fn call(name: &str, args: Option<&Map<String, Value>>) -> Option<tools::Output> {
    let def = TOOLS.iter().find(|t| t["name"] == name)?;
    let empty = Map::new();
    let map = args.unwrap_or(&empty);
    if let Err(e) = js::validate(&def["inputSchema"], Some(&Value::Object(map.clone())), "") {
        return Some(tools::Output {
            image: None,
            text: format!(
                "MCP error -32602: Input validation error: Invalid arguments for tool {name}: {e}"
            ),
            is_error: true,
        });
    }
    // Boxed: the tool futures are large, and on the stack they overflow a worker thread.
    Box::pin(tools::call(name, map)).await
}

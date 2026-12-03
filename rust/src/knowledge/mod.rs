//! The 18 `electron_*` knowledge tools. Every tool is pure over its
//! arguments: no file, process or network access.

pub mod build;
pub mod ipc;
pub mod js;
pub mod migration;
pub mod performance;
pub mod reference;
pub mod security;
pub mod static_analysis;
pub mod version;

use serde_json::{Map, Value};
use std::sync::LazyLock;

pub const LAST_VERIFIED: &str = "2026-11-29";
pub const ELECTRON_STABLE: i64 = 45;
pub const SUPPORTED_MIN: i64 = 28;
pub const SUPPORTED_MAX: i64 = 45;
pub const SOURCE_BREAKING_CHANGES: &str = "https://www.electronjs.org/docs/latest/breaking-changes";
pub const SOURCE_SECURITY: &str = "https://www.electronjs.org/docs/latest/tutorial/security";
pub const SOURCE_PERFORMANCE: &str = "https://www.electronjs.org/docs/latest/tutorial/performance";
pub const SOURCE_RELEASES: &str = "https://releases.electronjs.org";

/// Appended to every knowledge tool result except `electron_knowledge_version`.
pub fn knowledge_footer() -> String {
    format!(
        "\n\n---\n_Knowledge last verified {LAST_VERIFIED} (Electron v{ELECTRON_STABLE} stable). For anything newer, check {SOURCE_RELEASES}._"
    )
}

/// Server instructions for the knowledge tools. Some hosts render them once
/// per session and drop anything past 2000 bytes, so keep them short.
pub const SERVER_INSTRUCTIONS: &str = "\
Electron development knowledge. Every tool is read-only and pure over its arguments:
it reads no project file, runs nothing and makes no network call, so pass the code,
config or error text to analyze as a string argument.

Routing:
- Reviewing existing code: electron_audit_security, electron_lint_security,
  electron_audit_ipc_security, electron_audit_performance.
- Writing new code or config: electron_scaffold_project, electron_scaffold_ipc_channel,
  electron_generate_preload_bridge, electron_generate_window_manager,
  electron_configure_csp, electron_configure_fuses, electron_configure_auto_update,
  electron_configure_deep_linking.
- Upgrading Electron: electron_migrate_version for a version-to-version checklist,
  electron_check_deprecated_apis to scan code for removed or deprecated APIs.
- Build or packaging failures: electron_diagnose_build_error with the error output.
- Concepts: electron_explain_process_model, electron_explain_concept.
- electron_knowledge_version reports which Electron releases the embedded knowledge covers.";

/// Tool definitions (name, description, inputSchema, annotations), kept
/// identical to what the Node server lists.
pub static TOOLS: LazyLock<Vec<Value>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../tools.json")).expect("tools.json is valid JSON")
});

type Handler = fn(js::Args) -> String;

fn handler(name: &str) -> Option<Handler> {
    Some(match name {
        "electron_scaffold_ipc_channel" => ipc::scaffold_ipc_channel,
        "electron_generate_preload_bridge" => ipc::generate_preload_bridge,
        "electron_audit_ipc_security" => ipc::audit_ipc_security,
        "electron_generate_window_manager" => ipc::generate_window_manager,
        "electron_explain_process_model" => ipc::explain_process_model,
        "electron_audit_security" => security::audit_security,
        "electron_configure_fuses" => security::configure_fuses,
        "electron_configure_csp" => security::configure_csp,
        "electron_lint_security" => security::lint_security,
        "electron_diagnose_build_error" => build::diagnose_build_error,
        "electron_configure_auto_update" => build::configure_auto_update,
        "electron_configure_deep_linking" => build::configure_deep_linking,
        "electron_scaffold_project" => build::scaffold_project,
        "electron_migrate_version" => migration::migrate_version,
        "electron_check_deprecated_apis" => migration::check_deprecated_apis,
        "electron_audit_performance" => performance::audit_performance,
        "electron_explain_concept" => reference::explain_concept,
        "electron_knowledge_version" => version::knowledge_version,
        _ => return None,
    })
}

/// Run a tool's handler without schema validation (for tests).
pub fn run(name: &str, args: &Value) -> String {
    let empty = Map::new();
    let map = args.as_object().unwrap_or(&empty);
    let h = handler(name).unwrap_or_else(|| panic!("Tool not found: {name}"));
    h(js::Args(map))
}

/// Call a tool as the MCP server does: validate the arguments against the
/// tool's input schema, run it, and append the knowledge footer.
/// `Err` carries the text of an error result.
pub fn call(name: &str, args: Option<&Map<String, Value>>) -> Result<String, String> {
    let Some(def) = TOOLS.iter().find(|t| t["name"] == name) else {
        return Err(format!("MCP error -32602: Tool {name} not found"));
    };
    let empty = Map::new();
    let map = args.unwrap_or(&empty);
    let value = Value::Object(map.clone());
    js::validate(&def["inputSchema"], Some(&value), "").map_err(|e| {
        format!("MCP error -32602: Input validation error: Invalid arguments for tool {name}: {e}")
    })?;
    let h = handler(name).ok_or_else(|| format!("Error: no handler for {name}"))?;
    let text = h(js::Args(map));
    Ok(if name == version::KNOWLEDGE_VERSION_TOOL_NAME {
        text
    } else {
        text + &knowledge_footer()
    })
}

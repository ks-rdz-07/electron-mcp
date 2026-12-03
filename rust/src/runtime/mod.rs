//! Runtime tools: launch, attach to and drive Electron apps over the Chrome
//! DevTools Protocol. Stage 3 of the port carries the lifecycle tools, the page
//! tools and `run_script`; the rest of the Node server's runtime tools come later.

pub mod actions;
pub mod artifacts;
pub mod ax;
pub mod cdp;
pub mod main_proc;
pub mod network;
pub mod page;
pub mod page_tools;
pub mod paths;
pub mod process;
pub mod profile;
pub mod script;
pub mod secrets;
pub mod targets;
pub mod tools;
pub mod util;

use crate::knowledge::js;
use serde_json::{Map, Value};
use std::sync::LazyLock;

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

//! MCP server wiring: lists the tools, dispatches calls, serves the
//! `electron://server` resource and forwards process events as notifications.
// MCP logging notifications are deprecated in rmcp; the Node server sends them, so keep them.
#![allow(deprecated)]

use crate::{knowledge, runtime};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListResourcesResult, ListToolsResult, LoggingLevel, LoggingMessageNotificationParam,
    PaginatedRequestParams, ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult,
    Resource, ResourceContents, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::{NotificationContext, RequestContext};
use rmcp::{ErrorData as McpError, RoleServer, ServerHandler};
use serde_json::Value;

pub const NAME: &str = "electronjs-desktop-mcp-tool";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const SERVER_URI: &str = "electron://server";

#[derive(Clone, Default)]
pub struct Server;

/// Console errors (and all console output with live logging on) become log
/// notifications; lifecycle events also announce a changed resource list.
async fn forward_events(peer: rmcp::Peer<RoleServer>) {
    let mut rx = runtime::process::subscribe();
    loop {
        let event = match rx.recv().await {
            Ok(e) => e,
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            Err(_) => return,
        };
        let s = |k: &str| event[k].as_str().unwrap_or("").to_string();
        let (level, data) = if event["type"] == "console" {
            let lvl = s("level");
            let is_error = lvl == "error" || lvl == "assert";
            if !is_error && !runtime::tools::console_live_logging() {
                continue;
            }
            let level = match lvl.as_str() {
                _ if is_error => LoggingLevel::Error,
                "warning" | "warn" => LoggingLevel::Warning,
                _ => LoggingLevel::Info,
            };
            let text = format!(
                "[{}/{}] {lvl}: {}",
                s("processId"),
                s("targetId"),
                s("text")
            );
            (level, text)
        } else {
            let _ = peer.notify_resource_list_changed().await;
            (LoggingLevel::Info, event.to_string())
        };
        let _ = peer
            .notify_logging_message(LoggingMessageNotificationParam::new(
                level,
                Value::String(data),
            ))
            .await;
    }
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_logging()
                .enable_resources()
                .enable_tools()
                .build(),
        )
        .with_server_info(Implementation::new(NAME, VERSION))
        .with_instructions(knowledge::SERVER_INSTRUCTIONS)
    }

    async fn on_initialized(&self, context: NotificationContext<RoleServer>) {
        tokio::spawn(forward_events(context.peer));
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        // Node registers the runtime tools first, then the knowledge tools.
        let tools = runtime::TOOLS
            .iter()
            .chain(knowledge::TOOLS.iter())
            .map(|t| serde_json::from_value::<Tool>(t.clone()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        Ok(ListToolsResult::with_all_items(tools))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let args = request.arguments.as_ref();
        let result = if let Some(out) = runtime::call(&request.name, args).await {
            let mut content = Vec::new();
            if let Some((data, mime)) = out.image {
                content.push(ContentBlock::image(data, mime));
            }
            content.push(ContentBlock::text(out.text));
            if out.is_error {
                CallToolResult::error(content)
            } else {
                CallToolResult::success(content)
            }
        } else {
            match knowledge::call(&request.name, args) {
                Ok(text) => CallToolResult::success(vec![ContentBlock::text(text)]),
                Err(text) => CallToolResult::error(vec![ContentBlock::text(text)]),
            }
        };
        Ok(result.into())
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        let server = Resource::new(SERVER_URI, "server")
            .with_description(
                "Server identity: package version, uptime, Node/platform, capability counts",
            )
            .with_mime_type("application/json");
        Ok(ListResourcesResult::with_all_items(vec![server]))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, McpError> {
        if request.uri != SERVER_URI {
            return Err(McpError::resource_not_found(
                format!("Resource {} not found", request.uri),
                None,
            ));
        }
        let text = runtime::util::pretty(&runtime::tools::server_resource());
        let contents = ResourceContents::text(text, SERVER_URI).with_mime_type("application/json");
        Ok(ReadResourceResult::new(vec![contents]).into())
    }
}

//! MCP server wiring: lists the tools, dispatches calls, serves the
//! `electron://server` resource and forwards process events as notifications.
// MCP logging notifications are deprecated in rmcp; the Node server sends them, so keep them.
#![allow(deprecated)]

use crate::runtime::prompts::{self, PromptError};
use crate::runtime::resources::{self, Content, ReadError};
use crate::{knowledge, runtime};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, GetPromptRequestParams,
    GetPromptResponse, GetPromptResult, Implementation, ListPromptsResult,
    ListResourceTemplatesResult, ListResourcesResult, ListToolsResult, LoggingLevel,
    LoggingMessageNotificationParam, PaginatedRequestParams, Prompt, PromptMessage,
    ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult, Resource,
    ResourceContents, ResourceTemplate, Role, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::{NotificationContext, RequestContext};
use rmcp::{ErrorData as McpError, RoleServer, ServerHandler};
use serde_json::Value;

pub const NAME: &str = "electronjs-desktop-mcp-tool";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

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
                .enable_tools()
                .enable_tool_list_changed()
                .enable_prompts()
                .enable_prompts_list_changed()
                .enable_resources()
                .enable_resources_list_changed()
                .build(),
        )
        .with_server_info(Implementation::new(NAME, VERSION))
        .with_instructions(runtime::INSTRUCTIONS.as_str())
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

    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, McpError> {
        let list = prompts::PROMPTS
            .iter()
            .map(|p| serde_json::from_value::<Prompt>(p.clone()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        Ok(ListPromptsResult::with_all_items(list))
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, McpError> {
        match prompts::get(&request.name, request.arguments.as_ref()) {
            Ok(text) => {
                Ok(GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)]).into())
            }
            Err(PromptError::NotFound) => Err(McpError::invalid_params(
                format!("MCP error -32602: Prompt {} not found", request.name),
                None,
            )),
            Err(PromptError::Invalid(detail)) => Err(McpError::invalid_params(
                format!(
                    "MCP error -32602: Invalid arguments for prompt {}: {detail}",
                    request.name
                ),
                None,
            )),
        }
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        let list = resources::list()
            .into_iter()
            .map(serde_json::from_value::<Resource>)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        Ok(ListResourcesResult::with_all_items(list))
    }

    async fn list_resource_templates(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, McpError> {
        let list = resources::templates()
            .into_iter()
            .map(serde_json::from_value::<ResourceTemplate>)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        Ok(ListResourceTemplatesResult::with_all_items(list))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, McpError> {
        match resources::read(&request.uri).await {
            Ok(Content::Text { mime, text }) => Ok(ReadResourceResult::new(vec![
                ResourceContents::text(text, request.uri).with_mime_type(mime),
            ])
            .into()),
            Ok(Content::Blob { mime, data }) => Ok(ReadResourceResult::new(vec![
                ResourceContents::blob(data, request.uri).with_mime_type(mime),
            ])
            .into()),
            Err(ReadError::Failed(msg)) => Err(McpError::internal_error(msg, None)),
            Err(ReadError::NotFound) => Err(McpError::invalid_params(
                format!("MCP error -32602: Resource {} not found", request.uri),
                None,
            )),
        }
    }
}

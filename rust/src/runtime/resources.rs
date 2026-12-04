//! MCP resources: the static ones, the `electron://...` templates and the
//! dynamic entries that `resources/list` adds for each managed process, as in
//! the Node server's tools/resources.ts.

use crate::runtime::artifacts;
use crate::runtime::process::{self as pm, Proc, update_targets};
use crate::runtime::secrets;
use crate::runtime::targets::{self, classify_role};
use crate::runtime::util::{Obj, iso, pretty};
use base64::Engine;
use serde_json::{Value, json};
use std::sync::Arc;

/// What a read produced.
pub enum Content {
    Text { mime: String, text: String },
    Blob { mime: String, data: String },
}

pub enum ReadError {
    /// No resource has this URI.
    NotFound,
    /// The resource exists but could not be read (Node throws, giving -32603).
    Failed(String),
}

fn text(mime: &str, text: String) -> Result<Content, ReadError> {
    Ok(Content::Text {
        mime: mime.into(),
        text,
    })
}

fn fail<T>(msg: String) -> Result<T, ReadError> {
    Err(ReadError::Failed(msg))
}

const STATIC: [(&str, &str, &str, &str); 4] = [
    (
        "electron://server",
        "server",
        "Server identity: package version, uptime, Node/platform, capability counts",
        "application/json",
    ),
    (
        "electron://info",
        "info",
        "Overview of Electron apps managed by this server",
        "application/json",
    ),
    (
        "electron://targets",
        "targets",
        "All CDP targets across running Electron processes",
        "application/json",
    ),
    (
        "electron://artifacts",
        "artifacts",
        "List of all exported artifacts (screenshots, traces, heapsnapshots, HARs, PDFs)",
        "application/json",
    ),
];

/// `resources/templates/list`.
pub fn templates() -> Vec<Value> {
    let t = |name: &str, uri: &str, description: &str, mime: &str| json!({ "name": name, "uriTemplate": uri, "description": description, "mimeType": mime });
    vec![
        t(
            "process",
            "electron://process/{id}",
            "Detailed debug info for a managed Electron process",
            "application/json",
        ),
        t(
            "logs",
            "electron://logs/{id}",
            "Captured logs for a managed Electron process",
            "text/plain",
        ),
        t(
            "console",
            "electron://console/{id}",
            "Buffered console/exception messages",
            "application/json",
        ),
        t(
            "cdp-target",
            "electron://cdp/{processId}/{targetId}",
            "Read-only CDP target metadata",
            "application/json",
        ),
        t(
            "artifact",
            "electron://artifact/{id}",
            "Read an exported artifact by its artifact ID",
            "application/octet-stream",
        ),
    ]
}

/// `resources/list`: the static resources, then each template's entries.
pub fn list() -> Vec<Value> {
    let mut out: Vec<Value> = STATIC
        .iter()
        .map(|(uri, name, description, mime)| {
            json!({ "uri": uri, "name": name, "description": description, "mimeType": mime })
        })
        .collect();
    let procs = pm::all();
    let entry = |uri: String, name: String, description: String, mime: &str| json!({ "uri": uri, "name": name, "description": description, "mimeType": mime });
    for p in &procs {
        out.push(entry(
            format!("electron://process/{}", p.id),
            format!("Electron Process: {}", p.name),
            format!("Debug information for {} ({})", p.name, p.status()),
            "application/json",
        ));
    }
    for p in &procs {
        out.push(entry(
            format!("electron://logs/{}", p.id),
            format!("Electron Logs: {}", p.name),
            format!("Captured logs for {}", p.name),
            "text/plain",
        ));
    }
    for p in &procs {
        out.push(entry(
            format!("electron://console/{}", p.id),
            format!("Console: {}", p.name),
            format!("Buffered console messages for {}", p.name),
            "application/json",
        ));
    }
    for p in &procs {
        for t in p.targets() {
            let label = [
                targets::field(&t, "title"),
                targets::field(&t, "url"),
                targets::id(&t),
            ]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or("");
            out.push(entry(
                format!("electron://cdp/{}/{}", p.id, targets::id(&t)),
                format!("CDP: {label}"),
                format!("CDP target info for {}", targets::id(&t)),
                "application/json",
            ));
        }
    }
    for a in artifacts::list() {
        out.push(entry(
            format!("electron://artifact/{}", a.id),
            format!("Artifact: {} ({})", a.kind, a.process_id),
            format!("Exported {} file from {}", a.kind, a.path.display()),
            &a.mime_type,
        ));
    }
    out
}

/// A URI segment: non-empty, no `/`.
fn segment(s: &str) -> Option<&str> {
    (!s.is_empty() && !s.contains('/')).then_some(s)
}

fn process(id: &str) -> Result<Arc<Proc>, ReadError> {
    pm::get(id).ok_or_else(|| ReadError::Failed(format!("Process not found: {id}")))
}

pub async fn read(uri: &str) -> Result<Content, ReadError> {
    match uri {
        "electron://server" => {
            return text(
                "application/json",
                pretty(&crate::runtime::tools::server_resource()),
            );
        }
        "electron://info" => {
            return text(
                "application/json",
                pretty(&json!({ "processes": pm::list_processes() })),
            );
        }
        "electron://targets" => return targets_resource().await,
        "electron://artifacts" => {
            let list: Vec<Value> = artifacts::list()
                .iter()
                .map(|a| {
                    json!({
                        "id": a.id,
                        "processId": a.process_id,
                        "type": a.kind,
                        "filePath": a.path.to_string_lossy(),
                        "mimeType": a.mime_type,
                        "createdAt": iso(a.created_ms),
                    })
                })
                .collect();
            return text("application/json", pretty(&json!({ "artifacts": list })));
        }
        _ => {}
    }
    if let Some(id) = uri.strip_prefix("electron://process/").and_then(segment) {
        let p = process(id)?;
        let info = debug_info(&p).await;
        return text(
            "application/json",
            pretty(&secrets::redact_deep(&info, &p.secrets())),
        );
    }
    if let Some(id) = uri.strip_prefix("electron://logs/").and_then(segment) {
        let p = process(id)?;
        let logs = p.st.lock().unwrap().logs.join("");
        return text("text/plain", secrets::redact_str(&logs, &p.secrets()));
    }
    if let Some(id) = uri.strip_prefix("electron://console/").and_then(segment) {
        let p = process(id)?;
        let messages = serde_json::to_value(p.console()).unwrap_or_default();
        return text(
            "application/json",
            pretty(&secrets::redact_deep(&messages, &p.secrets())),
        );
    }
    if let Some((pid, tid)) = uri
        .strip_prefix("electron://cdp/")
        .and_then(|r| r.split_once('/'))
        .and_then(|(a, b)| Some((segment(a)?, segment(b)?)))
    {
        return cdp_target(pid, tid).await;
    }
    if let Some(id) = uri.strip_prefix("electron://artifact/").and_then(segment) {
        let Some(a) = artifacts::get(id) else {
            return fail(format!("Artifact not found: {id}"));
        };
        let bytes = std::fs::read(&a.path).map_err(|e| ReadError::Failed(e.to_string()))?;
        return Ok(
            if a.mime_type.starts_with("text/") || a.mime_type == "application/json" {
                Content::Text {
                    mime: a.mime_type,
                    text: String::from_utf8_lossy(&bytes).into_owned(),
                }
            } else {
                Content::Blob {
                    mime: a.mime_type,
                    data: base64::engine::general_purpose::STANDARD.encode(bytes),
                }
            },
        );
    }
    Err(ReadError::NotFound)
}

async fn targets_resource() -> Result<Content, ReadError> {
    let mut all = Vec::new();
    for p in pm::all() {
        if p.status() != "running" || p.debug_port.is_none() {
            continue;
        }
        match update_targets(&p, false, 500).await {
            Ok(ts) => {
                for t in ts {
                    all.push(json!({ "processId": p.id, "target": t }));
                }
            }
            Err(e) => eprintln!(
                "[electronjs-desktop-mcp-tool:warn] Could not update targets for {}: {e}",
                p.id
            ),
        }
    }
    text("application/json", pretty(&Value::Array(all)))
}

async fn cdp_target(pid: &str, tid: &str) -> Result<Content, ReadError> {
    let p = process(pid)?;
    if p.status() == "running"
        && p.debug_port.is_some()
        && let Err(e) = update_targets(&p, false, 500).await
    {
        eprintln!("[electronjs-desktop-mcp-tool:warn] Could not refresh targets for {pid}: {e}");
    }
    let Some(target) = p.targets().into_iter().find(|t| targets::id(t) == tid) else {
        return fail(format!("Target {tid} not found in process {pid}"));
    };
    text(
        "application/json",
        pretty(&json!({
            "processId": pid,
            "target": target,
            "hint": "Use evaluate, screenshot, get_dom, get_console_messages, or cdp_command tools",
        })),
    )
}

/// `getElectronDebugInfo`.
async fn debug_info(p: &Arc<Proc>) -> Value {
    if p.status() == "running"
        && p.debug_port.is_some()
        && let Err(e) = update_targets(p, false, 500).await
    {
        eprintln!(
            "[electronjs-desktop-mcp-tool:warn] [{}] Could not update CDP targets: {e}",
            p.id
        );
    }
    let mut summary = [0u64; 4]; // pages, workers, browser, other
    let ts = p.targets();
    let web_contents: Vec<Value> = ts
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let role = classify_role(targets::ty(t));
            summary[match role {
                "page" => 0,
                "worker" => 1,
                "browser" => 2,
                _ => 3,
            }] += 1;
            Obj::new()
                .set("id", i + 1)
                .opt("url", t.get("url").cloned())
                .opt("title", t.get("title").cloned())
                .opt("type", t.get("type").cloned())
                .set("role", role)
                .set("debuggable", targets::ws_url(t).is_some())
                .opt("debugPort", p.debug_port)
                .set("targetId", targets::id(t))
                .build()
        })
        .collect();
    let (status, console) = {
        let st = p.st.lock().unwrap();
        (st.status, st.console.clone())
    };
    let errors: Vec<_> = console
        .iter()
        .filter(|m| m.level == "error" || m.source == "exception")
        .collect();
    Obj::new()
        .set("id", p.id.as_str())
        .set("name", p.name.as_str())
        .set("status", status)
        .set("attached", p.attached)
        .opt("pid", p.pid)
        .opt("debugPort", p.debug_port)
        .set("startTime", iso(p.start_ms))
        .set("appPath", p.app_path.as_str())
        .set(
            "targetSummary",
            json!({ "pages": summary[0], "workers": summary[1], "browser": summary[2], "other": summary[3] }),
        )
        .set("webContents", web_contents)
        .set(
            "recentConsoleErrors",
            serde_json::to_value(&errors[errors.len().saturating_sub(10)..]).unwrap_or_default(),
        )
        .build()
}

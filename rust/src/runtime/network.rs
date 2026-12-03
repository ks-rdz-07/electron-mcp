//! Network tools: the buffered log, response bodies, blocking, headers, Fetch
//! stubs, idle waits, HAR export, throttling, downloads and the two network
//! composites. Port of tools/network.ts and the matching functions in
//! power-tools.ts and composite-tools.ts.

use crate::bail;
use crate::runtime::actions::wait_network_idle;
use crate::runtime::artifacts;
use crate::runtime::cdp::Cdp;
use crate::runtime::main_proc::{self, LOAD_ELECTRON};
use crate::runtime::page::{self, page_target};
use crate::runtime::page_tools::with_proc;
use crate::runtime::paths::validate_output_path;
use crate::runtime::process::{
    CDP_COMMAND_TIMEOUT_MS, Proc, cdp, connect_target, ensure_monitoring, execute,
};
use crate::runtime::secrets;
use crate::runtime::targets;
use crate::runtime::tools::{A, Output};
use crate::runtime::util::{Obj, Result, now_ms, num, random_hex, sleep_ms, with_timeout};
use base64::Engine;
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex, Weak};

pub(crate) async fn call(name: &str, a: &A<'_>, pid: Option<&str>) -> Option<Output> {
    let target = a.s("targetId");
    Some(match name {
        "get_network_log" => {
            with_proc(pid, |p| async move {
                if p.status() == "running" {
                    ensure_monitoring(&p, None).await;
                }
                let mut entries = p.st.lock().unwrap().network.clone();
                if let Some(status) = a.0.get("status").and_then(Value::as_f64) {
                    entries.retain(|e| e["status"].as_f64() == Some(status));
                }
                if a.b("failedOnly").unwrap_or(false) {
                    entries.retain(is_failure);
                }
                if let Some(pat) = a.s("urlPattern").filter(|s| !s.is_empty()) {
                    entries.retain(|e| url_has(e, pat));
                }
                if let Some(t) = a.i("tail").filter(|t| *t > 0) {
                    entries = tail(entries, t as usize);
                }
                let entries = secrets::redact_deep(&Value::from(entries), &p.secrets());
                let count = entries.as_array().map_or(0, Vec::len);
                Ok(json!({ "processId": p.id, "count": count, "entries": entries }))
            })
            .await
        }
        "get_response_body" => {
            with_proc(pid, |p| async move {
                let r = response_body(&p, a.s("requestId").unwrap_or(""), target).await?;
                Ok(Obj::new()
                    .set("processId", p.id.as_str())
                    .extend(&r)
                    .build())
            })
            .await
        }
        "block_urls" => {
            with_proc(pid, |p| async move {
                let urls = a.0.get("urls").cloned().unwrap_or(json!([]));
                let tid = enable_network(&p, target).await?;
                cdp(&p, &tid, "Network.setBlockedURLs", json!({ "urls": urls })).await?;
                Ok(json!({ "processId": p.id, "targetId": tid, "urls": urls }))
            })
            .await
        }
        "set_extra_headers" => {
            with_proc(pid, |p| async move {
                let headers = a.0.get("headers").cloned().unwrap_or(json!({}));
                let tid = enable_network(&p, target).await?;
                cdp(
                    &p,
                    &tid,
                    "Network.setExtraHTTPHeaders",
                    json!({ "headers": headers }),
                )
                .await?;
                Ok(json!({ "processId": p.id, "targetId": tid, "headers": headers }))
            })
            .await
        }
        "network_stub" => {
            with_proc(pid, |p| async move {
                let rule = Stub {
                    id: String::new(),
                    url_pattern: a.s("urlPattern").unwrap_or("").trim().to_string(),
                    action: a.s("action").unwrap_or("fulfill").to_string(),
                    status: a.i("status"),
                    body: a.s("body").map(String::from),
                    content_type: a.s("contentType").map(String::from),
                    headers: a.0.get("headers").and_then(Value::as_object).cloned(),
                    error_reason: a.s("errorReason").map(String::from),
                };
                network_stub(&p, rule, target).await
            })
            .await
        }
        "clear_network_stubs" => with_proc(pid, |p| async move { Ok(clear_stubs(&p).await) }).await,
        "wait_network_idle" => {
            with_proc(pid, |p| async move {
                let ms = |k| a.i(k).map(|v| v.max(0) as u64);
                wait_network_idle(&p, ms("idleMs"), ms("timeoutMs"), target).await
            })
            .await
        }
        "export_har" => {
            with_proc(pid, |p| async move {
                let r = export_har(&p, a.s("path")).await?;
                Ok(with_artifact(&p, "har", r))
            })
            .await
        }
        "emulate_network" => {
            with_proc(pid, |p| async move {
                let f = |k| a.0.get(k).and_then(Value::as_f64);
                emulate_network(
                    &p,
                    a.b("offline").unwrap_or(false),
                    f("latencyMs"),
                    f("downloadThroughput"),
                    f("uploadThroughput"),
                    a.b("clear").unwrap_or(false),
                    target,
                )
                .await
            })
            .await
        }
        "get_downloads" => {
            with_proc(pid, |p| async move {
                let r = get_downloads(&p, a.s("directory"), a.s("url")).await?;
                if let Some(path) = r["savePath"].as_str() {
                    artifacts::register(&p.id, "other", Path::new(path), None);
                }
                Ok(r)
            })
            .await
        }
        "network_failure_report" => {
            with_proc(pid, |p| async move {
                failure_report(
                    &p,
                    a.s("urlPattern"),
                    a.i("tail"),
                    a.b("exportHarFile") != Some(false),
                    a.s("harPath"),
                )
                .await
            })
            .await
        }
        "offline_resilience_check" => {
            with_proc(pid, |p| async move {
                resilience_check(
                    &p,
                    a.s("faultType").unwrap_or("offline"),
                    a.0.get("action"),
                    a.s("urlPattern"),
                    a.i("durationMs"),
                    target,
                )
                .await
            })
            .await
        }
        _ => return None,
    })
}

/// `{ ...result, artifactUri }` when the result names a written file.
pub(crate) fn with_artifact(p: &Proc, kind: &'static str, r: Value) -> Value {
    match r["path"].as_str() {
        Some(path) if !path.is_empty() => {
            let uri = artifacts::register(&p.id, kind, Path::new(path), None);
            Obj::new().extend(&r).set("artifactUri", uri).build()
        }
        _ => r,
    }
}

fn tail(v: Vec<Value>, n: usize) -> Vec<Value> {
    let from = v.len().saturating_sub(n);
    v[from..].to_vec()
}

/// Failed, or answered with status >= 400, or carrying an error text.
fn is_failure(e: &Value) -> bool {
    e["status"].as_f64().is_some_and(|s| s >= 400.0) || page::truthy(&e["errorText"])
}

fn url_has(e: &Value, pattern: &str) -> bool {
    e["url"]
        .as_str()
        .unwrap_or("")
        .to_lowercase()
        .contains(&pattern.to_lowercase())
}

async fn enable_network(p: &Arc<Proc>, target_id: Option<&str>) -> Result<String> {
    let tid = targets::id(&page_target(p, target_id, "page").await?).to_string();
    cdp(p, &tid, "Network.enable", json!({})).await?;
    Ok(tid)
}

pub async fn response_body(
    p: &Arc<Proc>,
    request_id: &str,
    target_id: Option<&str>,
) -> Result<Value> {
    if request_id.trim().is_empty() {
        bail!("requestId is required");
    }
    let tid = enable_network(p, target_id).await?;
    let r = cdp(
        p,
        &tid,
        "Network.getResponseBody",
        json!({ "requestId": request_id }),
    )
    .await?;
    Ok(json!({
        "targetId": tid,
        "requestId": request_id,
        "body": r["body"].as_str().unwrap_or(""),
        "base64Encoded": page::truthy(&r["base64Encoded"]),
    }))
}

// ---------------------------------------------------------------------------
// Fetch stubs

/// `*` is a wildcard; the whole URL must match, case-insensitively.
pub fn url_pattern_matches(pattern: &str, url: &str) -> bool {
    let trimmed = pattern.trim();
    if trimmed.is_empty() || url.is_empty() {
        return false;
    }
    let re = regex::escape(trimmed).replace(r"\*", ".*");
    Regex::new(&format!("(?is)^{re}$")).is_ok_and(|r| r.is_match(url))
}

#[derive(Clone)]
pub struct Stub {
    pub id: String,
    pub url_pattern: String,
    pub action: String,
    pub status: Option<i64>,
    pub body: Option<String>,
    pub content_type: Option<String>,
    pub headers: Option<Map<String, Value>>,
    pub error_reason: Option<String>,
}

struct StubSession {
    target_id: String,
    rules: Arc<Mutex<Vec<Stub>>>,
    client: Weak<Cdp>,
    task: Option<tokio::task::JoinHandle<()>>,
}

// shortcut: sessions of a stopped app are not cleaned up (Node's registerProcessCleanup); process ids are never reused, so this only holds memory
static STUBS: LazyLock<Mutex<HashMap<String, StubSession>>> = LazyLock::new(Mutex::default);

const MAX_STUB_BODY: usize = 256_000;

pub async fn network_stub(p: &Arc<Proc>, mut rule: Stub, target_id: Option<&str>) -> Result<Value> {
    if rule.url_pattern.is_empty() {
        bail!("urlPattern is required");
    }
    if rule
        .body
        .as_ref()
        .is_some_and(|b| b.encode_utf16().count() > MAX_STUB_BODY)
    {
        bail!("Stub body exceeds {MAX_STUB_BODY} characters");
    }
    let tid = targets::id(&page_target(p, target_id, "page").await?).to_string();
    let stale = {
        let map = STUBS.lock().unwrap();
        map.get(&p.id)
            .filter(|s| s.target_id != tid)
            .map(|s| s.target_id.clone())
    };
    if let Some(old) = stale {
        if let Some(s) = STUBS.lock().unwrap().remove(&p.id)
            && let Some(t) = s.task
        {
            t.abort();
        }
        let _ = execute(p, &old, "Fetch.disable", json!({}), 5_000).await;
    }
    let status = rule
        .status
        .unwrap_or(if rule.action == "fail" { 0 } else { 200 });
    rule.status = Some(status);
    rule.id = random_hex(4);
    let rules = {
        let mut map = STUBS.lock().unwrap();
        let s = map.entry(p.id.clone()).or_insert_with(|| StubSession {
            target_id: tid.clone(),
            rules: Arc::default(),
            client: Weak::new(),
            task: None,
        });
        let mut rules = s.rules.lock().unwrap();
        rules.retain(|r| r.url_pattern != rule.url_pattern);
        rules.push(rule.clone());
        rules.clone()
    };
    bind_stubs(p, &tid).await?;
    Ok(json!({
        "processId": p.id,
        "targetId": tid,
        "rule": { "id": rule.id, "urlPattern": rule.url_pattern, "action": rule.action, "status": status },
        "ruleCount": rules.len(),
    }))
}

async fn bind_stubs(p: &Arc<Proc>, tid: &str) -> Result<()> {
    ensure_monitoring(p, None).await;
    let client = connect_target(p, tid).await?;
    let patterns: Vec<Value> = {
        let mut map = STUBS.lock().unwrap();
        let Some(s) = map.get_mut(&p.id) else {
            bail!("No stub session for {}", p.id);
        };
        if !Weak::ptr_eq(&s.client, &Arc::downgrade(&client)) || s.task.is_none() {
            if let Some(t) = s.task.take() {
                t.abort();
            }
            s.client = Arc::downgrade(&client);
            s.task = Some(tokio::spawn(answer_paused(
                client.subscribe(),
                Arc::downgrade(&client),
                s.rules.clone(),
                p.id.clone(),
            )));
        }
        s.rules
            .lock()
            .unwrap()
            .iter()
            .map(|r| json!({ "urlPattern": r.url_pattern, "requestStage": "Request" }))
            .collect()
    };
    with_timeout(
        client.send("Fetch.enable", json!({ "patterns": patterns })),
        CDP_COMMAND_TIMEOUT_MS,
        "Fetch.enable",
    )
    .await?;
    Ok(())
}

async fn answer_paused(
    mut rx: tokio::sync::broadcast::Receiver<(String, Value)>,
    client: Weak<Cdp>,
    rules: Arc<Mutex<Vec<Stub>>>,
    process_id: String,
) {
    use tokio::sync::broadcast::error::RecvError;
    loop {
        let (method, params) = match rx.recv().await {
            Ok(e) => e,
            Err(RecvError::Lagged(_)) => continue,
            Err(RecvError::Closed) => return,
        };
        if method != "Fetch.requestPaused" {
            continue;
        }
        let Some(request_id) = params["requestId"].as_str() else {
            continue;
        };
        let url = params["request"]["url"].as_str().unwrap_or("");
        let rule = rules
            .lock()
            .unwrap()
            .iter()
            .find(|r| url_pattern_matches(&r.url_pattern, url))
            .cloned();
        let Some(c) = client.upgrade() else { return };
        let (m, body) = match rule {
            None => ("Fetch.continueRequest", json!({ "requestId": request_id })),
            Some(r) if r.action == "fail" => (
                "Fetch.failRequest",
                json!({ "requestId": request_id, "errorReason": r.error_reason.as_deref().unwrap_or("Failed") }),
            ),
            Some(r) => {
                let mut headers: Vec<(String, Value)> = vec![(
                    "Content-Type".into(),
                    r.content_type
                        .as_deref()
                        .unwrap_or("text/plain; charset=utf-8")
                        .into(),
                )];
                for (k, v) in r.headers.iter().flatten() {
                    match headers.iter_mut().find(|(n, _)| n == k) {
                        Some(slot) => slot.1 = v.clone(),
                        None => headers.push((k.clone(), v.clone())),
                    }
                }
                let headers: Vec<Value> = headers
                    .into_iter()
                    .map(|(name, value)| json!({ "name": name, "value": value }))
                    .collect();
                let status = r.status.unwrap_or(200);
                let b64 = base64::engine::general_purpose::STANDARD
                    .encode(r.body.as_deref().unwrap_or("").as_bytes());
                (
                    "Fetch.fulfillRequest",
                    json!({
                        "requestId": request_id,
                        "responseCode": status,
                        "responsePhrase": if status == 200 { "OK" } else { "Stubbed" },
                        "responseHeaders": headers,
                        "body": b64,
                    }),
                )
            }
        };
        if let Err(e) = c.send(m, body).await {
            let what = if url.is_empty() { request_id } else { url };
            eprintln!(
                "[electronjs-desktop-mcp-tool:warn] [{process_id}] Fetch stub for {what} failed: {e}"
            );
        }
    }
}

pub async fn clear_stubs(p: &Arc<Proc>) -> Value {
    let session = STUBS.lock().unwrap().remove(&p.id);
    let mut removed = 0;
    if let Some(s) = session {
        removed = s.rules.lock().unwrap().len();
        if let Some(t) = s.task {
            t.abort();
        }
        let _ = execute(p, &s.target_id, "Fetch.disable", json!({}), 5_000).await;
    }
    json!({ "processId": p.id, "cleared": true, "removed": removed })
}

// ---------------------------------------------------------------------------
// HAR

/// Best-effort HAR 1.2 from the buffered network log (no bodies/headers).
pub fn entries_to_har(entries: &[Value]) -> Value {
    let mut groups: Vec<(String, Vec<&Value>)> = Vec::new();
    for e in entries {
        let id = e["requestId"].as_str().unwrap_or("").to_string();
        match groups.iter_mut().find(|(k, _)| *k == id) {
            Some((_, list)) => list.push(e),
            None => groups.push((id, vec![e])),
        }
    }
    let mut har = Vec::new();
    for (_, evs) in &groups {
        if har.len() >= 500 {
            break;
        }
        let find = |ev: &str| evs.iter().find(|e| e["event"] == ev).copied();
        let (req, res, fail) = (find("request"), find("response"), find("failed"));
        let get =
            |e: Option<&Value>, k: &str| e.and_then(|e| e.get(k)).filter(|v| !v.is_null()).cloned();
        let Some(url) = get(req, "url").or(get(res, "url")) else {
            continue;
        };
        let first = evs.first().copied();
        har.push(
            Obj::new()
                .opt("startedDateTime", get(req, "timestamp").or(get(first, "timestamp")))
                .set("time", 0)
                .set(
                    "request",
                    json!({
                        "method": get(req, "method").unwrap_or(json!("GET")),
                        "url": url,
                        "httpVersion": "HTTP/1.1",
                        "headers": [],
                        "queryString": [],
                        "cookies": [],
                        "headersSize": -1,
                        "bodySize": -1,
                    }),
                )
                .set(
                    "response",
                    json!({
                        "status": get(res, "status").unwrap_or(json!(0)),
                        "statusText": get(fail, "errorText").unwrap_or(json!("")),
                        "httpVersion": "HTTP/1.1",
                        "headers": [],
                        "cookies": [],
                        "content": { "size": 0, "mimeType": get(res, "mimeType").unwrap_or(json!("")) },
                        "redirectURL": "",
                        "headersSize": -1,
                        "bodySize": -1,
                    }),
                )
                .set("cache", json!({}))
                .set("timings", json!({ "send": 0, "wait": 0, "receive": 0 }))
                .opt("_requestId", get(req, "requestId").or(get(first, "requestId")))
                .opt("_errorText", get(fail, "errorText"))
                .build(),
        );
    }
    json!({
        "log": {
            "version": "1.2",
            "creator": { "name": "electronjs-desktop-mcp-tool", "version": "1.0.0" },
            "entries": har,
        }
    })
}

/// Write `body` to the validated `path`, or a temp file named `<prefix>-<id>-<ms>.<ext>`.
pub(crate) fn write_output(
    p: &Proc,
    path: Option<&str>,
    prefix: &str,
    ext: &str,
    body: &[u8],
) -> Result<String> {
    let out = match path.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => s.to_string(),
        None => std::env::temp_dir()
            .join(format!(
                "electronjs-desktop-mcp-tool-{prefix}-{}-{}.{ext}",
                p.id,
                now_ms()
            ))
            .to_string_lossy()
            .into_owned(),
    };
    let resolved = validate_output_path(&out)?;
    if let Some(dir) = resolved.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(&resolved, body).map_err(|e| e.to_string())?;
    Ok(resolved.to_string_lossy().into_owned())
}

pub async fn export_har(p: &Arc<Proc>, path: Option<&str>) -> Result<Value> {
    ensure_monitoring(p, None).await;
    let har = entries_to_har(&p.st.lock().unwrap().network.clone());
    let body = crate::runtime::util::pretty(&har);
    let path = write_output(p, path, "har", "har", body.as_bytes())?;
    Ok(json!({
        "processId": p.id,
        "path": path,
        "bytes": body.len(),
        "entries": har["log"]["entries"].as_array().map_or(0, Vec::len),
    }))
}

// ---------------------------------------------------------------------------
// Throttling, downloads, composites

pub async fn emulate_network(
    p: &Arc<Proc>,
    offline: bool,
    latency_ms: Option<f64>,
    download: Option<f64>,
    upload: Option<f64>,
    clear: bool,
    target_id: Option<&str>,
) -> Result<Value> {
    let tid = enable_network(p, target_id).await?;
    let offline = !clear && offline;
    let latency = if clear {
        0.0
    } else {
        latency_ms.unwrap_or(0.0).max(0.0)
    };
    let down = if clear {
        -1.0
    } else {
        download.unwrap_or(-1.0)
    };
    let up = if clear { -1.0 } else { upload.unwrap_or(-1.0) };
    cdp(
        p,
        &tid,
        "Network.emulateNetworkConditions",
        json!({ "offline": offline, "latency": num(latency), "downloadThroughput": num(down), "uploadThroughput": num(up) }),
    )
    .await?;
    Ok(json!({ "targetId": tid, "offline": offline, "latencyMs": num(latency) }))
}

pub async fn get_downloads(
    p: &Arc<Proc>,
    directory: Option<&str>,
    url: Option<&str>,
) -> Result<Value> {
    let default = std::env::temp_dir().join("electronjs-desktop-mcp-tool-downloads");
    let dir = match directory {
        Some(d) => validate_output_path(d)?,
        None => validate_output_path(&default.to_string_lossy())?,
    };
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let q = |s: &str| Value::from(s).to_string();
    let expression = include_str!("js/downloads.js")
        .replace("${LOAD_ELECTRON}", LOAD_ELECTRON)
        .replace("${DIRECTORY}", &q(&dir.to_string_lossy()))
        .replace("${URL}", &q(url.unwrap_or("")));
    let value = main_proc::eval_main_ok(p, &expression, "get_downloads").await?;
    Ok(Obj::new()
        .set("processId", p.id.as_str())
        .extend(&value)
        .build())
}

async fn failure_report(
    p: &Arc<Proc>,
    url_pattern: Option<&str>,
    tail_n: Option<i64>,
    export: bool,
    har_path: Option<&str>,
) -> Result<Value> {
    if p.status() == "running" {
        ensure_monitoring(p, None).await;
    }
    let mut failures: Vec<Value> =
        p.st.lock()
            .unwrap()
            .network
            .iter()
            .filter(|e| is_failure(e))
            .cloned()
            .collect();
    if let Some(pat) = url_pattern.filter(|s| !s.is_empty()) {
        failures.retain(|e| url_has(e, pat));
    }
    if let Some(t) = tail_n.filter(|t| *t > 0) {
        failures = tail(failures, t as usize);
    }
    let mut with_bodies = Vec::new();
    for e in failures {
        let (mut body, mut error) = (None, None);
        if let Some(rid) = e["requestId"].as_str().filter(|s| !s.is_empty()) {
            match Box::pin(response_body(p, rid, e["targetId"].as_str())).await {
                Ok(r) => body = Some(r["body"].clone()),
                Err(err) => error = Some(err.message),
            }
        }
        with_bodies.push(
            Obj::new()
                .extend(&e)
                .opt("responseBody", body)
                .opt("responseError", error)
                .build(),
        );
    }
    let har = if export {
        let r = export_har(p, har_path).await?;
        Some(with_artifact(p, "har", r))
    } else {
        None
    };
    let report = Obj::new()
        .set("processId", p.id.as_str())
        .set("failureCount", with_bodies.len())
        .set("failures", with_bodies)
        .opt("har", har)
        .build();
    Ok(secrets::redact_deep(&report, &p.secrets()))
}

async fn resilience_check(
    p: &Arc<Proc>,
    fault: &str,
    action: Option<&Value>,
    url_pattern: Option<&str>,
    duration_ms: Option<i64>,
    target_id: Option<&str>,
) -> Result<Value> {
    let tid = targets::id(&page_target(p, target_id, "page").await?).to_string();
    let t = Some(tid.as_str());
    let duration = duration_ms.filter(|d| *d > 0).unwrap_or(1000) as u64;
    let errors = || -> Vec<String> {
        p.console()
            .into_iter()
            .filter(|c| c.level == "error")
            .map(|c| c.text)
            .collect()
    };

    let baseline = page::page_info(p, t).await?;
    let pre_errors = errors().len();
    match fault {
        "offline" => {
            emulate_network(p, true, None, None, None, false, t).await?;
        }
        "latency" => {
            let tp = Some(64.0 * 1024.0);
            emulate_network(p, false, Some(2000.0), tp, tp, false, t).await?;
        }
        "http500" => {
            let rule = Stub {
                id: String::new(),
                url_pattern: url_pattern
                    .filter(|s| !s.is_empty())
                    .unwrap_or("*")
                    .to_string(),
                action: "fulfill".into(),
                status: Some(500),
                body: Some(r#"{"error":"Simulated Chaos 500 Internal Error"}"#.into()),
                content_type: None,
                headers: None,
                error_reason: None,
            };
            Box::pin(network_stub(p, rule, t)).await?;
        }
        _ => {}
    }

    if let Some(act) = action {
        let s = |k: &str| act.get(k).and_then(Value::as_str);
        let _ = match (s("type"), s("selector"), s("text")) {
            (Some("click"), Some(sel), _) => {
                Box::pin(page::click(p, sel, t, "left")).await.map(|_| ())
            }
            (Some("type_text"), sel, Some(text)) => {
                Box::pin(page::type_text(p, text, sel, t, false, false))
                    .await
                    .map(|_| ())
            }
            _ => Ok(()),
        };
    }
    sleep_ms(duration.min(5000)).await;

    let fault_errors: Vec<String> = errors().into_iter().skip(pre_errors).collect();
    let during = main_proc::health_status(p, None).await.unwrap_or("healthy");

    let _ = emulate_network(p, false, None, None, None, true, t).await;
    let _ = clear_stubs(p).await;
    let _ = wait_network_idle(p, Some(300), Some(3000), t).await;
    sleep_ms(400).await;

    let after = page::page_info(p, t).await?;
    let post = main_proc::health_status(p, None).await.unwrap_or("healthy");
    let survived = during != "crashed" && post != "crashed";
    let recovered = post == "healthy" && page::truthy(&after["url"]);

    let mut findings = Vec::new();
    if !survived {
        findings.push("Electron renderer process crashed during network disruption.".to_string());
    }
    if !fault_errors.is_empty() {
        findings.push(format!(
            "Captured {} unhandled console error(s) during network disruption.",
            fault_errors.len()
        ));
    }
    if post == "unresponsive" {
        findings.push("Window event loop became unresponsive during network reconnection.".into());
    }
    if findings.is_empty() {
        findings.push(
            "Application handled network fault gracefully with zero unhandled exceptions or crashes."
                .into(),
        );
    }
    let grade = if !survived {
        "F"
    } else if post == "unresponsive" {
        "C"
    } else if !fault_errors.is_empty() {
        "B"
    } else {
        "A"
    };
    let state = |i: &Value| json!({ "url": i["url"], "title": i["title"] });
    Ok(json!({
        "processId": p.id,
        "faultType": fault,
        "resilienceGrade": grade,
        "grade": grade,
        "survived": survived,
        "recovered": recovered,
        "newErrorsDuringFault": fault_errors.into_iter().take(10).collect::<Vec<_>>(),
        "findings": findings,
        "baselineState": state(&baseline),
        "postRecoveryState": state(&after),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_patterns_match_like_node() {
        assert!(url_pattern_matches(
            "*api/users*",
            "https://x.test/api/users/1"
        ));
        assert!(url_pattern_matches("*API*", "https://x.test/api"));
        assert!(!url_pattern_matches(
            "*api/users",
            "https://x.test/api/users/1"
        ));
        assert!(url_pattern_matches(
            "https://a.test/x?y=(1)",
            "https://a.test/x?y=(1)"
        ));
        assert!(!url_pattern_matches("  ", "https://a.test/"));
    }

    #[test]
    fn har_groups_events_by_request() {
        let entries = vec![
            json!({ "timestamp": "t1", "requestId": "1", "event": "request", "method": "POST", "url": "https://a.test/" }),
            json!({ "timestamp": "t2", "requestId": "1", "event": "response", "url": "https://a.test/", "status": 201, "mimeType": "text/html" }),
            json!({ "timestamp": "t3", "requestId": "2", "event": "failed", "errorText": "net::ERR_FAILED" }),
            json!({ "timestamp": "t4", "requestId": "3", "event": "request", "url": "https://b.test/" }),
            json!({ "timestamp": "t5", "requestId": "3", "event": "failed", "errorText": "net::ERR_ABORTED" }),
        ];
        let har = entries_to_har(&entries);
        let es = har["log"]["entries"].as_array().unwrap();
        assert_eq!(es.len(), 2);
        assert_eq!(es[0]["request"]["method"], "POST");
        assert_eq!(es[0]["response"]["status"], 201);
        assert!(es[0].get("_errorText").is_none());
        assert_eq!(es[1]["request"]["method"], "GET");
        assert_eq!(es[1]["response"]["statusText"], "net::ERR_ABORTED");
        assert_eq!(es[1]["_errorText"], "net::ERR_ABORTED");
    }
}

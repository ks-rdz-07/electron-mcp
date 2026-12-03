//! Runtime tool handlers: argument handling and output shape, as in the Node
//! server's tools/connect.ts and tools/page.ts.

use crate::runtime::page::{self, WaitFor, page_target};
use crate::runtime::process::{self as pm, Proc};
use crate::runtime::targets::{self, classify_role, pick_by_role};
use crate::runtime::util::{Obj, Result, now_ms, pretty};
use serde_json::{Map, Value, json};
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// One tool result: text (plus an image for screenshot), and the error flag.
pub struct Output {
    pub image: Option<(String, String)>,
    pub text: String,
    pub is_error: bool,
}

impl Output {
    fn ok(v: Value) -> Output {
        Output {
            image: None,
            text: pretty(&v),
            is_error: false,
        }
    }
    fn err(msg: impl Into<String>) -> Output {
        Output {
            image: None,
            text: msg.into(),
            is_error: true,
        }
    }
}

fn from(r: Result<Value>) -> Output {
    match r {
        Ok(v) => Output::ok(v),
        Err(e) => Output::err(e.message),
    }
}

pub static STARTED_AT: LazyLock<u64> = LazyLock::new(now_ms);
static CONSOLE_LIVE: AtomicBool = AtomicBool::new(false);

pub fn console_live_logging() -> bool {
    CONSOLE_LIVE.load(Ordering::Relaxed)
}

struct A<'a>(&'a Map<String, Value>);

impl A<'_> {
    fn s(&self, k: &str) -> Option<&str> {
        self.0.get(k).and_then(Value::as_str)
    }
    fn i(&self, k: &str) -> Option<i64> {
        self.0.get(k).and_then(Value::as_f64).map(|f| f as i64)
    }
    fn b(&self, k: &str) -> Option<bool> {
        self.0.get(k).and_then(Value::as_bool)
    }
    fn strings(&self, k: &str) -> Vec<String> {
        self.0
            .get(k)
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default()
    }
}

fn session(p: &Proc, with_pid: bool, with_app: bool) -> Value {
    let st = p.st.lock().unwrap();
    let mut o = Obj::new()
        .set("id", p.id.as_str())
        .set("name", p.name.as_str())
        .set("status", st.status)
        .set("attached", p.attached);
    if with_pid {
        o = o.opt("pid", p.pid);
    }
    o = o
        .opt("debugPort", p.debug_port)
        .opt("inspectPort", p.inspect_port);
    if with_app {
        o = o.set("appPath", p.app_path.as_str());
    }
    o.set("targets", st.targets.clone().unwrap_or_default())
        .build()
}

const REF_UNSUPPORTED: &str = "ref needs the accessibility snapshot, which this Rust build does not have yet. Use selector instead.";

pub async fn call(name: &str, args: &Map<String, Value>) -> Option<Output> {
    let a = A(args);
    let pid = a.s("processId");
    Some(match name {
        "start_app" => from(
            async {
                let p = pm::start_app(
                    a.s("appPath").unwrap_or(""),
                    a.i("debugPort").map(|p| p as u16),
                    &a.strings("extraArgs"),
                    a.b("inspectMain").unwrap_or(false),
                )
                .await?;
                Ok(session(&p, true, true))
            }
            .await,
        ),
        "attach" => from(
            async {
                let p = pm::attach(a.i("debugPort").unwrap_or(0) as u16, a.s("name")).await?;
                Ok(session(&p, false, false))
            }
            .await,
        ),
        "attach_by_pid" => from(
            async {
                let p = pm::attach_by_pid(a.i("pid").unwrap_or(0) as u32, a.s("name")).await?;
                Ok(session(&p, true, false))
            }
            .await,
        ),
        "find_apps" => {
            let apps = pm::find_running_apps().await;
            Output::ok(json!({ "count": apps.len(), "apps": apps }))
        }
        "discover_apps" => {
            let start = a.i("startPort").unwrap_or(9222).max(0) as u64;
            let end = a.i("endPort").unwrap_or(9235).max(0) as u64;
            Output::ok(json!({ "found": pm::discover(start, end).await }))
        }
        "stop_app" => from(
            async {
                let id = match pid {
                    Some(id) => id.to_string(),
                    None => pm::resolve(None)?.id.clone(),
                };
                pm::stop(&id).await;
                Ok(json!({ "processId": id, "status": "stopped" }))
            }
            .await,
        ),
        "list_apps" => Output::ok(json!({ "processes": pm::list_processes() })),
        "diagnose" => from(pm::diagnose(pid).await),
        "doctor" => doctor(a.b("sampleFreePort")).await,
        "get_console_messages" => get_console_messages(&a).await,
        "list_targets" => from(list_targets(pid).await),
        "evaluate" => from(
            async {
                let p = pm::require_running(pid)?;
                pm::update_targets(&p, false, 500).await?;
                let ts = p.targets();
                let target = match (a.s("targetId"), a.s("role")) {
                    (Some(t), _) => targets::pick_page(&ts, &p.id, Some(t), "any")?,
                    (None, Some(role)) => pick_by_role(&ts, &p.id, role, None)?,
                    (None, None) => targets::pick_page(&ts, &p.id, None, "page")?,
                };
                let tid = targets::id(target).to_string();
                let result = pm::cdp(
                    &p,
                    &tid,
                    "Runtime.evaluate",
                    json!({
                        "expression": a.s("expression").unwrap_or(""),
                        "returnByValue": a.b("returnByValue").unwrap_or(true),
                        "awaitPromise": true,
                    }),
                )
                .await?;
                Ok(Obj::new()
                    .opt("processId", pid)
                    .set("targetId", tid)
                    .set("targetType", targets::ty(target))
                    .set("result", result)
                    .build())
            }
            .await,
        ),
        "screenshot" => {
            let r = async {
                let p = pm::require_running(pid)?;
                page::capture_screenshot(
                    &p,
                    a.s("targetId"),
                    a.s("format").unwrap_or("png"),
                    a.i("quality"),
                    a.s("selector"),
                )
                .await
            }
            .await;
            match r {
                Ok(shot) => {
                    let meta = Obj::new()
                        .opt("processId", pid)
                        .set("targetId", shot.target_id.as_str())
                        .set("mimeType", shot.mime_type)
                        .set("bytesBase64", shot.data.encode_utf16().count())
                        .set("clip", shot.clip.unwrap_or(Value::Null))
                        .build();
                    Output {
                        image: Some((shot.data, shot.mime_type.into())),
                        text: pretty(&meta),
                        is_error: false,
                    }
                }
                Err(e) => Output::err(e.message),
            }
        }
        "save_screenshot" => from(
            async {
                let p = pm::require_running(pid)?;
                let saved = page::save_screenshot(
                    &p,
                    a.s("path").unwrap_or(""),
                    a.s("targetId"),
                    a.s("format").unwrap_or("png"),
                    a.i("quality"),
                    a.s("selector"),
                )
                .await?;
                Ok(Obj::new().opt("processId", pid).extend(&saved).build())
            }
            .await,
        ),
        "get_dom" => from(
            async {
                let p = pm::require_running(pid)?;
                let (tid, html) = page::outer_html(&p, a.s("selector"), a.s("targetId")).await?;
                Ok(Obj::new()
                    .opt("processId", pid)
                    .set("targetId", tid)
                    .set("selector", a.s("selector").map_or(Value::Null, Value::from))
                    .set("html", html)
                    .build())
            }
            .await,
        ),
        "query_selector" => from(query_selector(&a, pid).await),
        "reload" => reload(&a, pid).await,
        "page_info" => from(
            async {
                let p = pm::require_running(pid)?;
                page::page_info(&p, a.s("targetId")).await
            }
            .await,
        ),
        "navigate" => from(
            async {
                let p = pm::require_running(pid)?;
                let r = page::navigate(
                    &p,
                    a.s("url").unwrap_or(""),
                    a.s("targetId"),
                    a.b("waitUntilLoad").unwrap_or(true),
                    a.i("timeoutMs").unwrap_or(15_000) as u64,
                )
                .await?;
                Ok(Obj::new().opt("processId", pid).extend(&r).build())
            }
            .await,
        ),
        "wait_for" => wait_for(&a, pid).await,
        "click" => from(
            async {
                let p = pm::require_running(pid)?;
                let (selector, r#ref) = (a.s("selector"), a.s("ref"));
                if selector.is_none() && r#ref.is_none() {
                    return Err("Must provide either 'selector' or 'ref'".into());
                }
                if r#ref.is_some() {
                    return Err(REF_UNSUPPORTED.into());
                }
                let r = page::click(
                    &p,
                    selector.unwrap_or(""),
                    a.s("targetId"),
                    a.s("button").unwrap_or("left"),
                )
                .await?;
                Ok(Obj::new().opt("processId", pid).extend(&r).build())
            }
            .await,
        ),
        "type_text" => from(
            async {
                let p = pm::require_running(pid)?;
                if a.s("ref").is_some() {
                    return Err(REF_UNSUPPORTED.into());
                }
                let r = page::type_text(
                    &p,
                    a.s("text").unwrap_or(""),
                    a.s("selector"),
                    a.s("targetId"),
                    a.b("clear").unwrap_or(false),
                    a.b("pressEnter").unwrap_or(false),
                )
                .await?;
                Ok(Obj::new().opt("processId", pid).extend(&r).build())
            }
            .await,
        ),
        "press_key" => from(
            async {
                let p = pm::require_running(pid)?;
                let r = page::press_key(
                    &p,
                    a.s("key").unwrap_or(""),
                    a.s("selector"),
                    &a.strings("modifiers"),
                    a.i("repeat").unwrap_or(1),
                    a.s("targetId"),
                )
                .await?;
                Ok(Obj::new().opt("processId", pid).extend(&r).build())
            }
            .await,
        ),
        _ => return None,
    })
}

fn platform() -> &'static str {
    match std::env::consts::OS {
        "windows" => "win32",
        "macos" => "darwin",
        other => other,
    }
}

fn arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "ia32",
        other => other,
    }
}

async fn doctor(sample_free_port: Option<bool>) -> Output {
    let env = |k: &str| std::env::var(k).ok();
    let set = |k: &str| env(k).filter(|v| !v.is_empty()).map(|_| "(set)");
    let electron = pm::resolve_electron_binary();
    let mut report = Obj::new()
        .set("ok", electron["resolved"].clone())
        .set("version", crate::server::VERSION)
        .set("uptimeMs", now_ms() - *STARTED_AT)
        .set("platform", platform())
        .set("arch", arch())
        .set("electronBinary", electron)
        .set(
            "env",
            json!({
                "ELECTRON_MCP_NO_SANDBOX": env("ELECTRON_MCP_NO_SANDBOX"),
                "ELECTRON_MCP_ALLOWED_ROOTS": set("ELECTRON_MCP_ALLOWED_ROOTS"),
                "ELECTRON_MCP_OUTPUT_ROOTS": set("ELECTRON_MCP_OUTPUT_ROOTS"),
                "CI": env("CI"),
                "DISPLAY": env("DISPLAY"),
            }),
        )
        .set("managedProcessCount", pm::all().len())
        .set("consoleLiveLogging", console_live_logging());
    if sample_free_port != Some(false) {
        match pm::allocate_local_port().await {
            Ok(p) => report = report.set("freePortSample", p),
            Err(e) => return Output::err(e.message),
        }
    }
    Output::ok(report.build())
}

async fn get_console_messages(a: &A<'_>) -> Output {
    let pid = a.s("processId");
    let p = match pm::resolve(pid) {
        Ok(p) => p,
        Err(e) => return Output::err(e.message),
    };
    if p.status() == "running" {
        pm::ensure_monitoring(&p, None).await;
    }
    let level = a.s("level").map(str::to_lowercase);
    let matches =
        |m: &pm::ConsoleMessage| level.as_ref().is_none_or(|l| m.level.to_lowercase() == *l);
    let all = p.console();
    let messages: Vec<&pm::ConsoleMessage> = match a.i("tail").filter(|t| *t > 0) {
        Some(tail) => {
            let mut v: Vec<&pm::ConsoleMessage> = all
                .iter()
                .rev()
                .filter(|m| matches(m))
                .take(tail as usize)
                .collect();
            v.reverse();
            v
        }
        None => all.iter().filter(|m| matches(m)).collect(),
    };
    Output::ok(
        Obj::new()
            .opt("processId", pid)
            .set("count", messages.len())
            .set(
                "messages",
                serde_json::to_value(messages).unwrap_or_default(),
            )
            .build(),
    )
}

async fn list_targets(pid: Option<&str>) -> Result<Value> {
    let procs: Vec<Arc<Proc>> = match pid {
        Some(id) => vec![pm::require_running(Some(id))?],
        None => pm::all(),
    };
    let mut out = Vec::new();
    for p in procs {
        if p.status() != "running" || p.debug_port.is_none() {
            continue;
        }
        match pm::update_targets(&p, false, 500).await {
            Ok(ts) => {
                for t in ts {
                    out.push(json!({ "processId": p.id, "role": classify_role(targets::ty(&t)), "target": t }));
                }
            }
            Err(e) => eprintln!(
                "[electronjs-desktop-mcp-tool:warn] Could not update targets for {}: {e}",
                p.id
            ),
        }
    }
    Ok(json!({ "targets": out }))
}

async fn query_selector(a: &A<'_>, pid: Option<&str>) -> Result<Value> {
    let p = pm::require_running(pid)?;
    let target = page_target(&p, a.s("targetId"), "page").await?;
    let tid = targets::id(&target).to_string();
    let selector = a.s("selector").unwrap_or("");
    let max = a.i("limit").unwrap_or(20);
    let expression = format!(
        "(() => {{
            const nodes = Array.from(document.querySelectorAll({}));
            return {{
              count: nodes.length,
              nodes: nodes.slice(0, {max}).map((el, index) => ({{
                index,
                tag: el.tagName.toLowerCase(),
                id: el.id || null,
                className: typeof el.className === 'string' ? el.className : null,
                text: (el.innerText || '').trim().slice(0, 200),
              }})),
            }};
          }})()",
        Value::from(selector)
    );
    let r = pm::cdp(
        &p,
        &tid,
        "Runtime.evaluate",
        json!({ "expression": expression, "returnByValue": true, "awaitPromise": true }),
    )
    .await?;
    Ok(Obj::new()
        .opt("processId", pid)
        .set("targetId", tid)
        .set("selector", selector)
        .opt("result", r["result"].get("value").cloned())
        .build())
}

async fn reload(a: &A<'_>, pid: Option<&str>) -> Output {
    let r = async {
        let p = pm::require_running(pid)?;
        let list = match a.s("targetId") {
            Some(t) => vec![page_target(&p, Some(t), "page").await?],
            None => {
                pm::update_targets(&p, false, 500).await?;
                p.targets()
                    .into_iter()
                    .filter(|t| {
                        let ty = targets::ty(t);
                        // Never reload main-process `node` inspect targets (no Page domain).
                        ty == "page"
                            || (targets::ws_url(t).is_some() && ty != "node" && ty != "browser")
                    })
                    .collect()
            }
        };
        if list.is_empty() {
            return Ok(None);
        }
        let mut reloaded = Vec::new();
        for t in list {
            let tid = targets::id(&t).to_string();
            let result = pm::cdp(
                &p,
                &tid,
                "Page.reload",
                json!({ "ignoreCache": a.b("ignoreCache").unwrap_or(false) }),
            )
            .await?;
            reloaded.push(json!({ "targetId": tid, "result": result }));
        }
        Ok::<_, crate::runtime::util::Error>(Some(
            Obj::new()
                .opt("processId", pid)
                .set("reloaded", reloaded)
                .build(),
        ))
    }
    .await;
    match r {
        Ok(Some(v)) => Output::ok(v),
        Ok(None) => Output::err("No reloadable targets found"),
        Err(e) => Output::err(e.message),
    }
}

async fn wait_for(a: &A<'_>, pid: Option<&str>) -> Output {
    let count_selector = a.s("countSelector");
    let min_count = a.i("minCount");
    let any = [
        "selector",
        "hidden",
        "enabled",
        "countSelector",
        "text",
        "urlIncludes",
        "consoleIncludes",
    ]
    .iter()
    .any(|k| a.s(k).is_some_and(|v| !v.is_empty()));
    if !any {
        return Output::err(
            "Provide at least one of: selector, hidden, enabled, countSelector, text, urlIncludes, consoleIncludes",
        );
    }
    if count_selector.is_some_and(|s| !s.is_empty()) != min_count.is_some() {
        return Output::err("countSelector and minCount must be provided together");
    }
    let nonempty = |k: &str| a.s(k).filter(|v| !v.is_empty());
    from(
        async {
            let p = pm::require_running(pid)?;
            if nonempty("consoleIncludes").is_some() {
                pm::ensure_monitoring(&p, None).await;
            }
            let r = page::wait_for(
                &p,
                WaitFor {
                    selector: nonempty("selector"),
                    hidden: nonempty("hidden"),
                    enabled: nonempty("enabled"),
                    count: count_selector.filter(|s| !s.is_empty()).zip(min_count),
                    text: nonempty("text"),
                    url_includes: nonempty("urlIncludes"),
                    console_includes: nonempty("consoleIncludes"),
                    timeout_ms: a.i("timeoutMs").map(|t| t as u64),
                    target_id: a.s("targetId"),
                    screenshot_on_timeout: a.b("screenshotOnTimeout").unwrap_or(false),
                },
            )
            .await?;
            Ok(Obj::new().opt("processId", pid).extend(&r).build())
        }
        .await,
    )
}

/// The `electron://server` resource.
pub fn server_resource() -> Value {
    json!({
        "name": "electronjs-desktop-mcp-tool",
        "version": crate::server::VERSION,
        "uptimeMs": now_ms() - *STARTED_AT,
        "platform": platform(),
        "arch": arch(),
        "managedProcessCount": pm::all().len(),
        "consoleLiveLogging": console_live_logging(),
        "capabilities": {
            "tools": "see tools/list (88 tools: lifecycle, inspect, hover, scroll, drag, select, permissions, clipboard, downloads, network emulation, pdf, vision/snapshot, a11y act, network stub, profiling, coverage, emulate, screencast, IPC, audits…)",
            "prompts": ["debug_blank_window", "find_renderer_exception", "ui_smoke_check", "attach_and_screenshot", "vision_then_act", "ax_then_assert"],
            "resources": [
                "electron://server", "electron://info", "electron://targets", "electron://process/{id}",
                "electron://logs/{id}", "electron://console/{id}", "electron://cdp/{processId}/{targetId}",
                "electron://artifacts", "electron://artifact/{id}"
            ]
        }
    })
}

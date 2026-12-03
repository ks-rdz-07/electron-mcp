//! Main-process, IPC and desktop tools: the handlers of tools/main.ts and the
//! functions behind them in power-tools.ts and desktop-tools.ts. Every script
//! runs in the app's main process over the `--inspect` target.

use crate::bail;
use crate::runtime::actions::eval_page;
use crate::runtime::cdp::Cdp;
use crate::runtime::main_proc::{
    self, RE_LIKELY_MAIN, eval_in_main_t, eval_main_ok, evaluate_main, render,
};
use crate::runtime::page;
use crate::runtime::page_tools::with_proc;
use crate::runtime::paths::{resolve, validate_output_path};
use crate::runtime::process::{CDP_COMMAND_TIMEOUT_MS, Proc, execute, push_capped, update_targets};
use crate::runtime::secrets;
use crate::runtime::targets::{self, classify_role, pick_page};
use crate::runtime::tools::{A, Output};
use crate::runtime::util::{Obj, Result, http_json, with_timeout};
use serde_json::{Map, Value, json};
use std::sync::Arc;

const MAX_IPC: usize = 500;
const MAIN_STATE: &str = include_str!("js/main_state.js");
const IPC_TAP: &str = include_str!("js/ipc_tap.js");
const IPC_DRAIN: &str = "(() => {
	const log = global.__electronMcpIpcLog || [];
	global.__electronMcpIpcLog = [];
	return Array.isArray(log) ? log : [];
})()";

pub(crate) async fn call(name: &str, a: &A<'_>, pid: Option<&str>) -> Option<Output> {
    let target = a.s("targetId");
    let id = |p: &Proc| Value::from(p.id.as_str());
    Some(match name {
        "evaluate_main" => {
            with_proc(pid, |p| async move {
                update_targets(&p, false, 500).await?;
                let (tid, ty, result) = main_proc::evaluate_main_with(
                    &p,
                    a.s("expression").unwrap_or(""),
                    target,
                    a.b("returnByValue").unwrap_or(true),
                )
                .await?;
                Ok(Obj::new()
                    .set("processId", id(&p))
                    .set("targetId", tid)
                    .set("targetType", ty)
                    .set("result", result)
                    .set("targets", targets_by_role(&p))
                    .build())
            })
            .await
        }
        "main_state" => with_proc(pid, |p| async move { main_state(&p).await }).await,
        "ipc_tap" => with_proc(pid, |p| async move { ipc_tap(&p).await }).await,
        "get_ipc_log" => {
            with_proc(pid, |p| async move {
                ipc_log(&p, a.i("tail"), a.b("refreshFromMain")).await
            })
            .await
        }
        "find_installed_apps" => {
            let apps = installed_apps();
            Output::ok(json!({ "count": apps.len(), "apps": apps }))
        }
        "webcontents_topology" => with_proc(pid, |p| async move { topology(&p).await }).await,
        "open_deep_link" => {
            with_proc(pid, |p| async move {
                open_deep_link(&p, a.s("url").unwrap_or(""), a.s("channel")).await
            })
            .await
        }
        "focus_window" => {
            with_proc(pid, |p| async move {
                let script = render(
                    include_str!("js/focus.js"),
                    &[
                        ("WINDOW_ID", &number_or_null(a.0.get("windowId"))),
                        (
                            "SHOW",
                            if a.b("show") == Some(false) {
                                "false"
                            } else {
                                "true"
                            },
                        ),
                    ],
                );
                let v = eval_main_ok(&p, &script, "focus_window").await?;
                Ok(Obj::new().set("processId", id(&p)).extend(&v).build())
            })
            .await
        }
        "get_clipboard" => {
            with_proc(pid, |p| async move {
                let v = eval_main_ok(&p, &clipboard_script(None, None), "get_clipboard").await?;
                Ok(Obj::new().set("processId", id(&p)).extend(&v).build())
            })
            .await
        }
        "set_clipboard" => {
            with_proc(pid, |p| async move {
                let (text, image) = (a.s("text"), a.s("imageDataUrl"));
                if text.is_none() && image.is_none() {
                    bail!("set_clipboard needs text or imageDataUrl");
                }
                let script = clipboard_script(text, image);
                let v = eval_main_ok(&p, &script, "set_clipboard").await?;
                Ok(Obj::new().set("processId", id(&p)).extend(&v).build())
            })
            .await
        }
        "set_permission" => {
            with_proc(pid, |p| async move {
                set_permission(
                    &p,
                    a.s("permission").unwrap_or(""),
                    a.b("grant").unwrap_or(false),
                    a.b("probe").unwrap_or(false),
                )
                .await
            })
            .await
        }
        "set_window_bounds" => {
            with_proc(pid, |p| async move {
                let mut patch = Map::new();
                for k in ["x", "y", "width", "height"] {
                    if let Some(v) = a.0.get(k).filter(|v| v.is_number()) {
                        patch.insert(k.to_string(), v.clone());
                    }
                }
                let script = render(
                    include_str!("js/bounds.js"),
                    &[
                        ("WINDOW_ID", &number_or_null(a.0.get("windowId"))),
                        ("PATCH", &Value::Object(patch).to_string()),
                    ],
                );
                let v = eval_main_ok(&p, &script, "set_window_bounds").await?;
                Ok(Obj::new().set("processId", id(&p)).extend(&v).build())
            })
            .await
        }
        "electron_security_audit" => {
            with_proc(pid, |p| async move { security_audit(&p).await }).await
        }
        "ipc_invoke" => {
            with_proc(pid, |p| async move {
                let args =
                    a.0.get("args")
                        .cloned()
                        .unwrap_or_else(|| Value::Array(Vec::new()));
                ipc_invoke(&p, a.s("channel").unwrap_or(""), &args, target).await
            })
            .await
        }
        "ipc_schema_inference" => {
            with_proc(pid, |p| async move {
                ipc_infer(&p, a.b("refreshFromMain") != Some(false), a.s("channel")).await
            })
            .await
        }
        "mock_electron_api" => {
            with_proc(pid, |p| async move {
                let (module, method) = (a.s("module").unwrap_or(""), a.s("method").unwrap_or(""));
                let returns =
                    a.0.get("returns")
                        .map_or("undefined".to_string(), Value::to_string);
                let implementation = a
                    .s("implementation")
                    .filter(|s| !s.is_empty())
                    .unwrap_or("null");
                let script = render(
                    include_str!("js/mock.js"),
                    &[
                        ("MODULE", &Value::from(module).to_string()),
                        ("METHOD", &Value::from(method).to_string()),
                        ("RETURNS", &returns),
                        ("IMPLEMENTATION", implementation),
                    ],
                );
                let (_, tid) = eval_in_main_t(&p, &script, target).await?;
                Ok(json!({ "module": module, "method": method, "mocked": true, "targetId": tid }))
            })
            .await
        }
        "get_mock_calls" => {
            with_proc(pid, |p| async move {
                let (module, method) = (a.s("module").unwrap_or(""), a.s("method").unwrap_or(""));
                let key = format!("{module}.{method}");
                let script = render(
                    include_str!("js/mock_calls.js"),
                    &[("KEY", &Value::from(key).to_string())],
                );
                let (val, _) = eval_in_main_t(&p, &script, target).await?;
                Ok(Obj::new()
                    .set("module", module)
                    .set("method", method)
                    .opt("callCount", val.get("callCount").cloned())
                    .opt("calls", val.get("calls").cloned())
                    .build())
            })
            .await
        }
        "restore_electron_mocks" => {
            with_proc(pid, |p| async move {
                let opt = |k: &str| match a.s(k).filter(|s| !s.is_empty()) {
                    Some(s) => Value::from(s).to_string(),
                    None => "null".to_string(),
                };
                let script = render(
                    include_str!("js/mock_restore.js"),
                    &[("MODULE", &opt("module")), ("METHOD", &opt("method"))],
                );
                Ok(eval_in_main_t(&p, &script, target).await?.0)
            })
            .await
        }
        "get_application_menu" => {
            with_proc(pid, |p| async move {
                let script = render(include_str!("js/menu.js"), &[]);
                Ok(eval_in_main_t(&p, &script, target).await?.0)
            })
            .await
        }
        "click_menu_item" => {
            with_proc(pid, |p| async move {
                let opt = |k: &str| a.0.get(k).map_or("null".to_string(), Value::to_string);
                let script = render(
                    include_str!("js/menu_click.js"),
                    &[
                        ("PATH", &opt("path")),
                        ("ID", &opt("id")),
                        ("ROLE", &opt("role")),
                    ],
                );
                Ok(eval_in_main_t(&p, &script, target).await?.0)
            })
            .await
        }
        "trigger_shortcut" => {
            with_proc(pid, |p| async move {
                let script = render(
                    include_str!("js/shortcut.js"),
                    &[(
                        "ACCELERATOR",
                        &Value::from(a.s("accelerator").unwrap_or("")).to_string(),
                    )],
                );
                Ok(eval_in_main_t(&p, &script, target).await?.0)
            })
            .await
        }
        "get_process_health" => {
            with_proc(pid, |p| async move {
                main_proc::process_health(&p, target).await
            })
            .await
        }
        "ipc_fuzz_and_verify" => {
            with_proc(pid, |p| async move {
                let channels = a.strings("channels");
                crate::runtime::repro::fuzz_ipc(
                    &p,
                    &channels,
                    a.i("iterations"),
                    a.i("timeoutMs"),
                    target,
                )
                .await
            })
            .await
        }
        "repro_bundle" => {
            with_proc(pid, |p| async move {
                crate::runtime::repro::repro_bundle(&p, a.s("outputPath"), a.s("notes"), target)
                    .await
            })
            .await
        }
        _ => return None,
    })
}

/// `JSON.stringify(n)` for an optional number, `null` when absent.
fn number_or_null(v: Option<&Value>) -> String {
    v.filter(|v| v.is_number())
        .map_or("null".to_string(), Value::to_string)
}

/// `listTargetsByRole`.
pub(crate) fn targets_by_role(p: &Proc) -> Value {
    let list: Vec<Value> = p
        .targets()
        .iter()
        .map(|t| {
            let ty = targets::ty(t);
            let likely = ty == "node"
                || ty == "browser"
                || RE_LIKELY_MAIN.is_match(&format!(
                    "{ty} {} {}",
                    targets::field(t, "title"),
                    targets::field(t, "url")
                ));
            Obj::new()
                .set("id", targets::id(t))
                .set("type", ty)
                .set("role", classify_role(ty))
                .opt("title", t.get("title").cloned())
                .opt("url", t.get("url").cloned())
                .set("likelyMain", likely)
                .build()
        })
        .collect();
    Value::Array(list)
}

/// The evaluated value of a `Runtime.evaluate` response, `None` when absent or null.
pub(crate) fn value_of(r: &Value) -> Option<&Value> {
    r["result"].get("value").filter(|v| !v.is_null())
}

/// Run a script in the main process under the 20 s limit; its value and target id.
async fn run_main(p: &Arc<Proc>, script: &str, label: &str) -> Result<(String, Value, Value)> {
    let (tid, _, r) = with_timeout(
        evaluate_main(p, script, None),
        CDP_COMMAND_TIMEOUT_MS,
        label,
    )
    .await?;
    let value = value_of(&r).cloned().unwrap_or(Value::Null);
    Ok((tid, value, r))
}

fn error_text(v: &Value, fallback: &str) -> String {
    v["error"].as_str().unwrap_or(fallback).to_string()
}

pub(crate) async fn main_state(p: &Arc<Proc>) -> Result<Value> {
    let (tid, value, raw) = run_main(p, &render(MAIN_STATE, &[]), "main_state").await?;
    if value["ok"] == false {
        bail!(
            "{}",
            error_text(&value, "main_state failed in main process")
        );
    }
    let main = if value.is_null() { raw } else { value };
    Ok(json!({ "processId": p.id, "targetId": tid, "main": main }))
}

async fn ipc_tap(p: &Arc<Proc>) -> Result<Value> {
    let (tid, value, _) = run_main(p, &render(IPC_TAP, &[]), "ipc_tap").await?;
    if value["ok"] == false {
        bail!("{}", error_text(&value, "ipc_tap failed in main process"));
    }
    Ok(Obj::new()
        .set("processId", p.id.as_str())
        .set("targetId", tid)
        .extend(&value)
        .build())
}

async fn ipc_log(p: &Arc<Proc>, tail: Option<i64>, refresh: Option<bool>) -> Result<Value> {
    if refresh != Some(false) {
        drain_ipc(p).await;
    }
    let entries: Vec<Value> = {
        let st = p.st.lock().unwrap();
        match tail {
            Some(t) => {
                let from = st.ipc.len().saturating_sub(t.max(0) as usize);
                st.ipc[from..].to_vec()
            }
            None => st.ipc.clone(),
        }
    };
    let entries = secrets::redact_deep(&Value::Array(entries), &p.secrets());
    Ok(json!({ "processId": p.id, "entries": entries }))
}

/// Move the entries the tap collected in the main process into the session buffer.
async fn drain_ipc(p: &Arc<Proc>) {
    match run_main(p, IPC_DRAIN, "get_ipc_log/drain").await {
        Ok((_, Value::Array(list), _)) => {
            let mut st = p.st.lock().unwrap();
            for entry in list {
                if entry.is_object() || entry.is_array() {
                    push_capped(&mut st.ipc, entry, MAX_IPC);
                }
            }
        }
        Ok(_) => {}
        Err(e) => eprintln!(
            "[electronjs-desktop-mcp-tool:warn] [{}] ipc drain failed: {e}",
            p.id
        ),
    }
}

// ---------------------------------------------------------------------------
// Installed apps

const MAX_INSTALLED: usize = 200;

/// Best-effort scan for packaged Electron apps in the usual install folders.
// shortcut: names sort by lowercase text, not ICU collation like Node's localeCompare; add a collation crate if order must match for accented names
fn installed_apps() -> Vec<Value> {
    use std::path::{Path, PathBuf};
    let mut found: Vec<(String, PathBuf, &'static str, &'static str)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut add = |name: String, path: &Path, platform: &'static str, kind: &'static str| {
        if found.len() >= MAX_INSTALLED {
            return;
        }
        let key = resolve(&path.to_string_lossy());
        if seen.insert(key.clone()) {
            found.push((name, key, platform, kind));
        }
    };
    let names = |root: &Path| -> Vec<String> {
        std::fs::read_dir(root)
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default()
    };
    let looks_electron = |dir: &Path| {
        ["electron.exe", "chrome_100_percent.pak", "Electron.app"]
            .iter()
            .any(|f| dir.join(f).exists())
            || dir.join("resources").join("app.asar").exists()
            || dir.join("Resources").join("app.asar").exists()
    };
    let home = crate::runtime::paths::home_dir();
    if cfg!(target_os = "macos") {
        for root in [PathBuf::from("/Applications"), home.join("Applications")] {
            for name in names(&root) {
                if !name.ends_with(".app") {
                    continue;
                }
                let app = root.join(&name);
                let contents = app.join("Contents");
                if contents
                    .join("Frameworks")
                    .join("Electron Framework.framework")
                    .exists()
                    || contents.join("Resources").join("app.asar").exists()
                    || looks_electron(&contents.join("MacOS"))
                {
                    add(
                        name.trim_end_matches(".app").to_string(),
                        &app,
                        "darwin",
                        "app-bundle",
                    );
                }
            }
        }
    } else if cfg!(windows) {
        let roots: Vec<PathBuf> = ["LOCALAPPDATA", "PROGRAMFILES", "PROGRAMFILES(X86)"]
            .iter()
            .filter_map(std::env::var_os)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .collect();
        for root in roots {
            for name in names(&root) {
                let dir = root.join(&name);
                if !dir.is_dir() || !looks_electron(&dir) {
                    continue;
                }
                let exe = [dir.join(format!("{name}.exe")), dir.join("app.exe")]
                    .into_iter()
                    .find(|p| p.exists())
                    .unwrap_or_else(|| dir.clone());
                add(name, &exe, "win32", "exe");
            }
        }
    } else {
        let line = |body: &str, key: &str| {
            body.lines()
                .find_map(|l| l.strip_prefix(key))
                .map(|v| v.trim().to_string())
        };
        for root in [
            PathBuf::from("/usr/share/applications"),
            home.join(".local/share/applications"),
        ] {
            for name in names(&root) {
                if !name.ends_with(".desktop") {
                    continue;
                }
                let desktop = root.join(&name);
                let Ok(body) = std::fs::read_to_string(&desktop) else {
                    continue;
                };
                let lower = body.to_lowercase();
                if !lower.contains("electron") && !lower.contains("app.asar") {
                    continue;
                }
                let exec = line(&body, "Exec=")
                    .and_then(|l| l.split_whitespace().next().map(String::from))
                    .filter(|s| !s.is_empty());
                let app_name = line(&body, "Name=")
                    .unwrap_or_else(|| name.trim_end_matches(".desktop").into());
                let path = exec.map_or(desktop, PathBuf::from);
                add(app_name, &path, "linux", "desktop");
            }
        }
    }
    found.sort_by_key(|f| f.0.to_lowercase());
    found
        .into_iter()
        .map(|(name, path, platform, kind)| {
            json!({ "name": name, "path": path.to_string_lossy(), "platform": platform, "kind": kind })
        })
        .collect()
}

// ---------------------------------------------------------------------------
// webContents topology

async fn topology(p: &Arc<Proc>) -> Result<Value> {
    update_targets(p, false, 500).await?;
    let cdp_targets = targets_by_role(p);
    let main = match run_main(
        p,
        &render(include_str!("js/topology.js"), &[]),
        "webcontents_topology",
    )
    .await
    {
        Ok((_, v, _)) if v["ok"] == false => Some(json!({ "ok": false, "error": v["error"] })),
        Ok((_, v, _)) => (!v.is_null()).then_some(v),
        Err(e) => Some(json!({ "ok": false, "error": e.message })),
    };
    let windows = main
        .as_ref()
        .and_then(|m| m["windows"].as_array())
        .cloned()
        .unwrap_or_default();
    let links: Vec<Value> = windows
        .iter()
        .map(|w| {
            let url = w["url"].as_str();
            let found = url.and_then(|u| {
                cdp_targets.as_array()?.iter().find(|t| {
                    t["url"].as_str().is_some_and(|tu| {
                        !tu.is_empty()
                            && !u.is_empty()
                            && (tu == u || tu.starts_with(u) || u.starts_with(tu))
                    })
                })
            });
            Obj::new()
                .opt(
                    "webContentsId",
                    w["webContentsId"]
                        .is_number()
                        .then(|| w["webContentsId"].clone()),
                )
                .opt("cdpTargetId", found.map(|t| t["id"].clone()))
                .opt("url", url)
                .build()
        })
        .collect();
    Ok(Obj::new()
        .set("processId", p.id.as_str())
        .set("cdpTargets", cdp_targets)
        .opt("main", main)
        .set("links", links)
        .build())
}

// ---------------------------------------------------------------------------
// Deep link, clipboard, permissions

async fn open_deep_link(p: &Arc<Proc>, url: &str, channel: Option<&str>) -> Result<Value> {
    let url = url.trim();
    if url.is_empty() {
        bail!("url is required");
    }
    let quoted = Value::from(url).to_string();
    let script = render(
        include_str!("js/deeplink.js"),
        &[
            ("URL", &quoted),
            ("CHANNEL", &Value::from(channel.unwrap_or("")).to_string()),
        ],
    );
    let (_, value, _) = run_main(p, &script, "open_deep_link").await?;
    if value.is_null() || value["ok"] == false {
        bail!("{}", error_text(&value, "open_deep_link failed"));
    }
    let renderer = async {
        let info = page::page_info(p, None).await?;
        let tid = info["targetId"].as_str().unwrap_or("").to_string();
        eval_page(p, &tid, &format!("window.__DEEP_LINK__ = {quoted}; true")).await?;
        Ok::<_, crate::runtime::util::Error>(())
    }
    .await;
    let renderer = match renderer {
        Ok(()) => Value::from(url),
        Err(e) => json!({ "error": e.message }),
    };
    Ok(Obj::new()
        .set("processId", p.id.as_str())
        .extend(&value)
        .set("renderer", renderer)
        .build())
}

fn clipboard_script(text: Option<&str>, image: Option<&str>) -> String {
    let q = |v: Option<&str>| v.map_or("null".to_string(), |s| Value::from(s).to_string());
    render(
        include_str!("js/clipboard.js"),
        &[("TEXT", &q(text)), ("IMAGE", &q(image))],
    )
}

async fn set_permission(
    p: &Arc<Proc>,
    permission: &str,
    grant: bool,
    probe: bool,
) -> Result<Value> {
    let permission = permission.trim();
    if permission.is_empty() {
        bail!("permission is required");
    }
    let script = render(
        include_str!("js/permission.js"),
        &[
            ("PERMISSION", &Value::from(permission).to_string()),
            ("GRANT", if grant { "true" } else { "false" }),
            ("PROBE", if probe { "true" } else { "false" }),
        ],
    );
    let mut value = eval_main_ok(p, &script, "set_permission").await?;
    let names = cdp_permission_names(permission);
    if grant && !names.is_empty() {
        let granted = async {
            let Some(port) = p.debug_port else {
                bail!("Process has no DevTools port");
            };
            grant_browser_permissions(port, &names).await?;
            update_targets(p, false, 500).await?;
            let ts = p.targets();
            let page = pick_page(&ts, &p.id, None, "page")?;
            let query_name = if permission == "media" { "camera" } else { permission };
            let expression = format!(
                "(() => {{ try {{ return {} === \"notifications\" ? Notification.permission : \"skip\"; }} catch (err) {{ return \"err:\" + (err && err.message); }} }})()",
                Value::from(query_name)
            );
            let queried = execute(
                p,
                targets::id(page),
                "Runtime.evaluate",
                json!({ "expression": expression, "returnByValue": true }),
                4_000,
            )
            .await?;
            Ok::<_, crate::runtime::util::Error>(queried["result"].get("value").cloned())
        }
        .await;
        if let Some(m) = value.as_object_mut() {
            m.insert("cdpGranted".into(), json!(names));
            match granted {
                Ok(checked) => {
                    m.insert("checked".into(), checked.unwrap_or(Value::Null));
                }
                Err(e) => {
                    m.insert("cdpGrantError".into(), e.message.into());
                }
            }
        }
    }
    Ok(Obj::new()
        .set("processId", p.id.as_str())
        .extend(&value)
        .build())
}

async fn grant_browser_permissions(port: u16, permissions: &[&str]) -> Result<()> {
    let version = http_json(port, "/json/version", 5_000).await?;
    let Some(url) = version["webSocketDebuggerUrl"]
        .as_str()
        .filter(|s| !s.is_empty())
    else {
        bail!("DevTools browser websocket is missing");
    };
    let client = Cdp::connect(url, None).await?;
    let r = client
        .send(
            "Browser.grantPermissions",
            json!({ "permissions": permissions }),
        )
        .await;
    client.close();
    r.map(|_| ())
}

fn cdp_permission_names(permission: &str) -> Vec<&'static str> {
    match permission {
        "notifications" => vec!["notifications"],
        "geolocation" => vec!["geolocation"],
        "media" => vec!["audioCapture", "videoCapture"],
        "midi" => vec!["midi"],
        "clipboard-read" | "clipboard-sanitized-write" => vec!["clipboardReadWrite"],
        _ => vec![],
    }
}

// ---------------------------------------------------------------------------
// Security audit

fn js_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Fuse flags of an app executable. The path comes from the app under audit,
/// so it goes through the path guard before the file is read.
pub(crate) fn read_fuses(exe_path: &Value) -> Value {
    let unfused = json!({ "status": "unfused-or-dev" });
    let Some(exe) = exe_path.as_str().filter(|s| !s.is_empty()) else {
        return unfused;
    };
    let resolved = match validate_output_path(exe) {
        Ok(r) => r,
        Err(e) => {
            return json!({ "status": "unchecked", "reason": format!("Path guard refused {exe}: {}", e.message) });
        }
    };
    if !resolved.exists() {
        return unfused;
    }
    // shortcut: reads the whole executable like Node does, stream it if apps over a few hundred MB matter
    let Ok(buf) = std::fs::read(&resolved) else {
        return unfused;
    };
    const SENTINEL: &[u8] = b"dL7pKGdnNz796PbbjQW5vHjj";
    let Some(idx) = buf.windows(SENTINEL.len()).position(|w| w == SENTINEL) else {
        return unfused;
    };
    let at = |n: usize| buf.get(idx + n).copied();
    let tri = |n: usize| match at(n) {
        Some(0x32) => json!(false),
        Some(0x31) => json!(true),
        _ => json!("unfused"),
    };
    json!({
        "sentinelFound": true,
        "status": "fused",
        "runAsNode": tri(24),
        "enableCookieEncryption": at(25) == Some(0x31),
        "nodeOptions": tri(26),
        "nodeCliInspect": tri(27),
        "embeddedAsarIntegrityValidation": at(28) == Some(0x31),
        "onlyLoadAppFromAsar": at(29) == Some(0x31),
    })
}

struct Check {
    id: &'static str,
    title: &'static str,
    severity: &'static str,
    bad: fn(&Value) -> bool,
    bad_details: &'static str,
    good_details: &'static str,
    recommendation: &'static str,
}

fn on(w: &Value, k: &str) -> bool {
    crate::runtime::page::truthy(&w[k])
}

const CHECKS: [Check; 7] = [
    Check {
        id: "node-integration",
        title: "Node.js integration disabled in renderer",
        severity: "critical",
        bad: |w| on(w, "nodeIntegration"),
        bad_details: "nodeIntegration is enabled on webContents ID(s): ",
        good_details: "nodeIntegration is properly disabled across all webContents",
        recommendation: "Ensure nodeIntegration is false on all BrowserWindow and webPreferences.",
    },
    Check {
        id: "context-isolation",
        title: "Context isolation enabled",
        severity: "critical",
        bad: |w| !on(w, "contextIsolation"),
        bad_details: "contextIsolation is disabled on webContents ID(s): ",
        good_details: "contextIsolation is enabled across all webContents",
        recommendation: "Always set contextIsolation: true to prevent renderer scripts from tampering with preload APIs.",
    },
    Check {
        id: "sandbox",
        title: "Chromium OS sandbox enabled",
        severity: "high",
        bad: |w| !on(w, "sandbox"),
        bad_details: "sandbox is disabled on webContents ID(s): ",
        good_details: "sandbox is enabled across all webContents",
        recommendation: "Enable sandbox: true on all webPreferences to restrict renderer OS privileges.",
    },
    Check {
        id: "web-security",
        title: "Web security (CORS/SOP) enabled",
        severity: "critical",
        bad: |w| !on(w, "webSecurity"),
        bad_details: "webSecurity is explicitly disabled on webContents ID(s): ",
        good_details: "webSecurity is enabled on all webContents",
        recommendation: "Never disable webSecurity: false in production applications.",
    },
    Check {
        id: "allow-running-insecure-content",
        title: "Insecure mixed-content execution blocked",
        severity: "high",
        bad: |w| on(w, "allowRunningInsecureContent"),
        bad_details: "allowRunningInsecureContent is enabled on webContents ID(s): ",
        good_details: "allowRunningInsecureContent is disabled",
        recommendation: "Keep allowRunningInsecureContent false to prevent HTTP content in HTTPS contexts.",
    },
    Check {
        id: "set-window-open-handler",
        title: "Custom window.open handler configured",
        severity: "medium",
        bad: |w| !on(w, "hasWindowOpenHandler"),
        bad_details: "No setWindowOpenHandler configured on webContents ID(s): ",
        good_details: "setWindowOpenHandler is configured to control new window creation",
        recommendation: "Register webContents.setWindowOpenHandler() to reject unexpected window openings or route to shell.openExternal.",
    },
    Check {
        id: "navigation-guard",
        title: "Navigation guard listener installed",
        severity: "medium",
        bad: |w| !on(w, "willNavigateGuarded"),
        bad_details: "No will-navigate listener on webContents ID(s): ",
        good_details: "will-navigate listener is installed to guard remote navigation",
        recommendation: "Attach a will-navigate event listener to prevent windows from navigating to untrusted external URLs.",
    },
];

async fn security_audit(p: &Arc<Proc>) -> Result<Value> {
    update_targets(p, false, 500).await?;
    let (_, data, _) = run_main(
        p,
        &render(include_str!("js/audit.js"), &[]),
        "electron_security_audit",
    )
    .await?;
    if data.is_null() || data["ok"] == false {
        bail!(
            "{}",
            error_text(&data, "electron_security_audit failed in main process")
        );
    }
    let audited: Vec<Value> = data["webContents"].as_array().cloned().unwrap_or_default();
    let mut findings = Vec::new();
    for c in &CHECKS {
        let bad: Vec<&Value> = audited.iter().filter(|w| (c.bad)(w)).collect();
        let ids = bad
            .iter()
            .map(|w| js_text(&w["id"]))
            .collect::<Vec<_>>()
            .join(", ");
        findings.push(finding(
            c.id,
            c.title,
            c.severity,
            bad.is_empty(),
            if bad.is_empty() {
                c.good_details.to_string()
            } else {
                format!("{}{ids}", c.bad_details)
            },
            c.recommendation,
        ));
    }
    let fuses = read_fuses(&data["exePath"]);
    if on(&data, "isPackaged") && fuses["status"] == "fused" {
        if fuses["runAsNode"] != false {
            findings.push(finding(
                "fuse-run-as-node",
                "runAsNode fuse disabled in packaged app",
                "medium",
                false,
                "The runAsNode fuse is not disabled; app can be executed as a node interpreter with ELECTRON_RUN_AS_NODE".into(),
                "Disable the runAsNode fuse using @electron/fuses during build.",
            ));
        }
        if fuses["nodeCliInspect"] != false {
            findings.push(finding(
                "fuse-node-cli-inspect",
                "nodeCliInspect fuse disabled in packaged app",
                "medium",
                false,
                "The nodeCliInspect fuse is not disabled; app can be inspected via --inspect flags"
                    .into(),
                "Disable the nodeCliInspect fuse using @electron/fuses during build.",
            ));
        }
    }
    let mut score: i64 = 100;
    for f in &findings {
        if f["passed"] == false {
            score -= match f["severity"].as_str() {
                Some("critical") => 35,
                Some("high") => 20,
                Some("medium") => 10,
                Some("low") => 5,
                _ => 0,
            };
        }
    }
    let score = score.clamp(0, 100);
    let grade = match score {
        90.. => "A",
        80.. => "B",
        70.. => "C",
        60.. => "D",
        _ => "F",
    };
    let failed = findings.iter().filter(|f| f["passed"] == false).count();
    let verdict = if failed == 0 {
        "All checks passed!".to_string()
    } else {
        format!("{failed} finding(s) require attention.")
    };
    let summary = format!(
        "Electron Security Audit: Score {score}/100 (Grade {grade}). {verdict} Evaluated {} webContents.",
        audited.len()
    );
    Ok(json!({
        "processId": p.id,
        "score": score,
        "grade": grade,
        "summary": summary,
        "webContentsCount": audited.len(),
        "findings": findings,
        "webContents": audited,
        "fuses": fuses,
    }))
}

fn finding(
    id: &str,
    title: &str,
    severity: &str,
    passed: bool,
    details: String,
    recommendation: &str,
) -> Value {
    json!({
        "id": id,
        "title": title,
        "severity": severity,
        "passed": passed,
        "details": details,
        "recommendation": recommendation,
    })
}

// ---------------------------------------------------------------------------
// IPC invoke and schema inference

/// Call a main-process IPC handler, or emit the event, from the main process.
pub(crate) async fn ipc_invoke(
    p: &Arc<Proc>,
    channel: &str,
    args: &Value,
    target_id: Option<&str>,
) -> Result<Value> {
    update_targets(p, false, 500).await?;
    let t = main_proc::pick_main_target(p, target_id)?;
    let script = render(
        include_str!("js/ipc_invoke.js"),
        &[
            ("CHANNEL", &Value::from(channel).to_string()),
            ("ARGS", &args.to_string()),
        ],
    );
    let res = with_timeout(
        execute(
            p,
            targets::id(&t),
            "Runtime.evaluate",
            json!({ "expression": script, "returnByValue": true, "awaitPromise": true }),
            CDP_COMMAND_TIMEOUT_MS,
        ),
        CDP_COMMAND_TIMEOUT_MS,
        "ipc_invoke",
    )
    .await?;
    let val = value_of(&res).cloned().unwrap_or(Value::Null);
    if val.is_null() || val["ok"] == false {
        match val["error"].as_str().filter(|s| !s.is_empty()) {
            Some(e) => bail!("{e}"),
            None => bail!("ipc_invoke failed for channel \"{channel}\""),
        }
    }
    Ok(Obj::new()
        .set("processId", p.id.as_str())
        .extend(&val)
        .build())
}

struct Contract {
    calls: u64,
    handle: u64,
    to_renderer: u64,
    to_main: u64,
    arg_types: Vec<Vec<&'static str>>,
    sample: Vec<Value>,
}

fn arg_type(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Array(_) => "unknown[]",
        Value::Object(_) => "Record<string, unknown>",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
    }
}

/// Infer channel contracts from the buffered tap traffic.
pub(crate) async fn ipc_infer(
    p: &Arc<Proc>,
    refresh: bool,
    channel: Option<&str>,
) -> Result<Value> {
    if refresh {
        drain_ipc(p).await;
    }
    let mut entries: Vec<Value> = p.st.lock().unwrap().ipc.clone();
    if let Some(c) = channel.filter(|c| !c.is_empty()) {
        entries.retain(|e| e["channel"].as_str() == Some(c));
    }
    let mut chans: Vec<(String, Contract)> = Vec::new();
    for e in &entries {
        let Some(name) = e["channel"].as_str().filter(|c| !c.is_empty()) else {
            continue;
        };
        let at = match chans.iter().position(|(n, _)| n == name) {
            Some(i) => i,
            None => {
                chans.push((
                    name.to_string(),
                    Contract {
                        calls: 0,
                        handle: 0,
                        to_renderer: 0,
                        to_main: 0,
                        arg_types: Vec::new(),
                        sample: Vec::new(),
                    },
                ));
                chans.len() - 1
            }
        };
        let ch = &mut chans[at].1;
        ch.calls += 1;
        match e["direction"].as_str() {
            Some("main->renderer") => ch.to_renderer += 1,
            Some("renderer->main") => ch.to_main += 1,
            Some("handle") => ch.handle += 1,
            _ => {}
        }
        let parsed = e["argsPreview"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(|s| {
                let s = s.strip_suffix('\u{2026}').unwrap_or(s);
                serde_json::from_str::<Value>(s).unwrap_or_else(|_| json!([e["argsPreview"]]))
            });
        if let Some(Value::Array(args)) = parsed {
            if ch.sample.is_empty() {
                ch.sample = args.clone();
            }
            ch.arg_types.push(args.iter().map(arg_type).collect());
        }
    }
    let mut channels = Map::new();
    let mut signatures = Vec::new();
    for (name, ch) in &chans {
        let max = ch.arg_types.iter().map(Vec::len).max().unwrap_or(0);
        let consensus: Vec<String> = (0..max)
            .map(|i| {
                let mut seen: Vec<&str> = Vec::new();
                for list in &ch.arg_types {
                    if let Some(t) = list.get(i)
                        && !seen.contains(t)
                    {
                        seen.push(t);
                    }
                }
                if seen.is_empty() {
                    "unknown".to_string()
                } else {
                    seen.join(" | ")
                }
            })
            .collect();
        let params = consensus
            .iter()
            .enumerate()
            .map(|(i, t)| format!("arg{i}: {t}"))
            .collect::<Vec<_>>()
            .join(", ");
        let ret = if ch.handle > 0 {
            "Promise<unknown>"
        } else {
            "void"
        };
        signatures.push(format!("  \"{name}\"({params}): {ret};"));
        channels.insert(
            name.clone(),
            json!({
                "channel": name,
                "calls": ch.calls,
                "directions": { "mainToRenderer": ch.to_renderer, "rendererToMain": ch.to_main, "handle": ch.handle },
                "inferredArgTypes": consensus,
                "sampleArgs": ch.sample,
                "typescriptSignature": format!("({params}) => {ret}"),
            }),
        );
    }
    let declarations = [
        "// Auto-inferred IPC contracts from electronjs-desktop-mcp-tool".to_string(),
        "export interface InferredIpcChannels {".to_string(),
    ]
    .into_iter()
    .chain(signatures)
    .chain(["}".to_string()])
    .collect::<Vec<_>>()
    .join("\n");
    let report = json!({
        "processId": p.id,
        "channelCount": chans.len(),
        "totalEntries": entries.len(),
        "channels": channels,
        "typescriptDeclarations": declarations,
    });
    Ok(secrets::redact_deep(&report, &p.secrets()))
}

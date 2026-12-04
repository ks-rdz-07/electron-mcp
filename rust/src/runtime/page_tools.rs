//! Handlers for the page tools added in stage 3 of the port: argument
//! handling and output shape, as in the Node server's tools/page.ts.

use crate::runtime::actions::{self as act, Checks};
use crate::runtime::artifacts;
use crate::runtime::ax;
use crate::runtime::page::{self, WaitFor};
use crate::runtime::process::{self as pm, Proc, cdp};
use crate::runtime::script;
use crate::runtime::secrets;
use crate::runtime::tools::{A, Output, from, set_console_live_logging};
use crate::runtime::util::{Obj, Result, now_ms, pretty};
use serde_json::{Map, Value, json};
use std::future::Future;
use std::sync::Arc;

/// `withProcess` / the try-catch around `requireRunningProcess`.
pub(crate) async fn with_proc<F, Fut>(pid: Option<&str>, f: F) -> Output
where
    F: FnOnce(Arc<Proc>) -> Fut,
    Fut: Future<Output = Result<Value>>,
{
    // Boxed: inline, every arm's future adds to one poll frame and overflows the stack.
    from(Box::pin(async { f(pm::require_running(pid)?).await }).await)
}

/// `{ processId, ...result }`, with `processId` from the arguments.
fn spread(pid: Option<&str>, r: Value) -> Value {
    Obj::new().opt("processId", pid).extend(&r).build()
}

fn cookie_args(a: &A, keys: &[&str]) -> Map<String, Value> {
    keys.iter()
        .filter_map(|k| a.0.get(*k).map(|v| (k.to_string(), v.clone())))
        .collect()
}

const ENTER: [&str; 2] = ["keyDown", "keyUp"];

pub(crate) async fn call(name: &str, a: &A<'_>, pid: Option<&str>) -> Option<Output> {
    let target = a.s("targetId");
    Some(match name {
        "get_logs" => {
            let p = match pm::resolve(pid) {
                Ok(p) => p,
                Err(e) => return Some(Output::err(e.message)),
            };
            let (status, logs) = {
                let st = p.st.lock().unwrap();
                let tail = a.i("tail").filter(|t| *t > 0).map(|t| t as usize);
                let from = tail.map_or(0, |t| st.logs.len().saturating_sub(t));
                (st.status, st.logs[from..].join(""))
            };
            let logs = secrets::redact_str(&logs, &p.secrets());
            Output::ok(
                Obj::new()
                    .opt("processId", pid)
                    .set("status", status)
                    .set("logs", logs)
                    .build(),
            )
        }
        "pause" => {
            with_proc(pid, |p| async move {
                let (tid, ev) = act::pause(&p, target).await?;
                Ok(Obj::new()
                    .opt("processId", pid)
                    .set("targetId", tid)
                    .set("paused", true)
                    .set("pauseEvent", ev)
                    .build())
            })
            .await
        }
        "resume" => {
            with_proc(pid, |p| async move {
                let (tid, result) = act::resume(&p, target).await?;
                Ok(Obj::new()
                    .opt("processId", pid)
                    .set("targetId", tid)
                    .set("result", result)
                    .build())
            })
            .await
        }
        "cdp_command" => {
            let method = a.s("method").unwrap_or("");
            if !method.contains('.') {
                return Some(Output::err(
                    "CDP method must be in \"Domain.method\" form",
                ));
            }
            with_proc(pid, |p| async move {
                let t = page::page_target(&p, target, "page").await?;
                let tid = crate::runtime::targets::id(&t).to_string();
                let params = a.0.get("params").cloned().unwrap_or(json!({}));
                let result = cdp(&p, &tid, method, params).await?;
                Ok(Obj::new()
                    .opt("processId", pid)
                    .set("targetId", tid)
                    .set("method", method)
                    .set("result", result)
                    .build())
            })
            .await
        }
        "click" | "hover" => {
            with_proc(pid, |p| async move {
                let (selector, r#ref) = (a.s("selector"), a.s("ref"));
                if selector.unwrap_or("").is_empty() && r#ref.unwrap_or("").is_empty() {
                    return Err("Must provide either 'selector' or 'ref'".into());
                }
                if let Some(r#ref) = r#ref.filter(|r| !r.is_empty()) {
                    let (tid, backend, x, y) = act::ref_point(&p, r#ref, target).await?;
                    if name == "click" {
                        let button = a.s("button").unwrap_or("left");
                        ax::mouse_click(&p, &tid, x, y, button).await?;
                    } else {
                        cdp(
                            &p,
                            &tid,
                            "Input.dispatchMouseEvent",
                            json!({ "type": "mouseMoved", "x": x, "y": y }),
                        )
                        .await?;
                    }
                    return Ok(Obj::new()
                        .opt("processId", pid)
                        .set("targetId", tid)
                        .set("ref", r#ref)
                        .set("backendDOMNodeId", backend)
                        .set("x", crate::runtime::util::num(x))
                        .set("y", crate::runtime::util::num(y))
                        .build());
                }
                let sel = selector.unwrap_or("");
                let r = if name == "click" {
                    page::click(&p, sel, target, a.s("button").unwrap_or("left")).await?
                } else {
                    act::hover(&p, sel, target).await?
                };
                Ok(spread(pid, r))
            })
            .await
        }
        "type_text" => {
            with_proc(pid, |p| async move {
                let text = a.s("text").unwrap_or("");
                let Some(r#ref) = a.s("ref").filter(|r| !r.is_empty()) else {
                    let r = page::type_text(
                        &p,
                        text,
                        a.s("selector"),
                        target,
                        a.b("clear").unwrap_or(false),
                        a.b("pressEnter").unwrap_or(false),
                    )
                    .await?;
                    return Ok(spread(pid, r));
                };
                let tid = crate::runtime::targets::id(&page::page_target(&p, target, "page").await?)
                    .to_string();
                let backend = ax::resolve_ref(&p, r#ref, Some(&tid)).await?;
                cdp(&p, &tid, "DOM.focus", json!({ "backendNodeId": backend })).await?;
                if a.b("clear").unwrap_or(false) {
                    cdp(
                        &p,
                        &tid,
                        "Runtime.evaluate",
                        json!({ "expression": ax::CLEAR_ACTIVE, "awaitPromise": true }),
                    )
                    .await?;
                }
                let (resolved, masked) =
                    secrets::resolve_placeholders(text, &mut |s| p.add_secret(s))?;
                if !resolved.is_empty() {
                    cdp(&p, &tid, "Input.insertText", json!({ "text": resolved })).await?;
                }
                if a.b("pressEnter").unwrap_or(false) {
                    for ty in ENTER {
                        cdp(
                            &p,
                            &tid,
                            "Input.dispatchKeyEvent",
                            json!({ "type": ty, "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13, "nativeVirtualKeyCode": 13 }),
                        )
                        .await?;
                    }
                }
                Ok(Obj::new()
                    .opt("processId", pid)
                    .set("targetId", tid)
                    .set("ref", r#ref)
                    .set("typed", masked)
                    .build())
            })
            .await
        }
        "scroll" => {
            with_proc(pid, |p| async move {
                let f = |k| a.0.get(k).and_then(Value::as_f64);
                let r = act::scroll(&p, a.s("selector"), f("deltaX"), f("deltaY"), target).await?;
                Ok(spread(pid, r))
            })
            .await
        }
        "drag" => {
            with_proc(pid, |p| async move {
                let r = act::drag(
                    &p,
                    a.s("fromSelector").unwrap_or(""),
                    a.s("toSelector").unwrap_or(""),
                    target,
                    a.s("data"),
                )
                .await?;
                Ok(spread(pid, r))
            })
            .await
        }
        "set_console_live" => {
            let on = set_console_live_logging(a.b("enabled").unwrap_or(false));
            Output::ok(json!({
                "consoleLiveLogging": on,
                "note": "Errors/asserts always emit MCP logs. When enabled, log/info/warn/debug also stream live.",
            }))
        }
        "get_cookies" => {
            with_proc(pid, |p| async move {
                Ok(spread(pid, act::get_cookies(&p, &a.strings("urls"), target).await?))
            })
            .await
        }
        "set_cookie" => {
            with_proc(pid, |p| async move {
                let c = cookie_args(
                    a,
                    &["name", "value", "url", "domain", "path", "secure", "httpOnly", "sameSite", "expires"],
                );
                Ok(spread(pid, act::set_cookie(&p, c, target).await?))
            })
            .await
        }
        "delete_cookie" => {
            with_proc(pid, |p| async move {
                let c = cookie_args(a, &["name", "url", "domain", "path"]);
                Ok(spread(pid, act::delete_cookie(&p, c, target).await?))
            })
            .await
        }
        "get_storage" => {
            with_proc(pid, |p| async move {
                let kind = a.s("kind").unwrap_or("localStorage");
                Ok(spread(pid, act::get_storage(&p, kind, target).await?))
            })
            .await
        }
        "set_storage" => {
            with_proc(pid, |p| async move {
                let kind = a.s("kind").unwrap_or("localStorage");
                let empty = Map::new();
                let entries = a.0.get("entries").and_then(Value::as_object).unwrap_or(&empty);
                let clear = a.b("clear").unwrap_or(false);
                Ok(spread(pid, act::set_storage(&p, kind, entries, clear, target).await?))
            })
            .await
        }
        "clear_buffers" => {
            let p = match pm::resolve(pid) {
                Ok(p) => p,
                Err(e) => return Some(Output::err(e.message)),
            };
            let flags = ["console", "network", "logs", "ipc", "audits"];
            let what: Vec<&str> = if flags.iter().any(|f| a.0.contains_key(*f)) {
                flags.into_iter().filter(|f| a.b(f).unwrap_or(false)).collect()
            } else {
                vec!["console", "network", "logs"]
            };
            Output::ok(spread(pid, act::clear_buffers(&p, &what)))
        }
        "snapshot" => {
            with_proc(pid, |p| async move {
                let s = ax::snapshot(&p, a.i("depth"), target, ax::DEFAULT_AX_NODES).await?;
                Ok(spread(pid, s.to_json()))
            })
            .await
        }
        "vision" => {
            let r = Box::pin(async {
                let p = pm::require_running(pid)?;
                act::vision(&p, target, a.b("includeScreenshot").unwrap_or(true)).await
            })
            .await;
            match r {
                Err(e) => Output::err(e.message),
                Ok(v) => match v.image {
                    Some(data) if !data.is_empty() => {
                        let mut report = v.report;
                        report["screenshot"]["data"] = json!("[see image]");
                        Output {
                            image: Some((data, "image/png".into())),
                            text: pretty(&report),
                            is_error: false,
                        }
                    }
                    _ => Output::ok(v.report),
                },
            }
        }
        "highlight" => {
            with_proc(pid, |p| async move {
                act::highlight(&p, a.s("selector").unwrap_or(""), a.i("durationMs"), target).await
            })
            .await
        }
        "click_ax" => {
            with_proc(pid, |p| async move {
                ax::click_by_ax(
                    &p,
                    a.s("name").unwrap_or(""),
                    a.s("role"),
                    a.b("exact").unwrap_or(false),
                    a.s("button").unwrap_or("left"),
                    target,
                )
                .await
            })
            .await
        }
        "type_ax" => {
            with_proc(pid, |p| async move {
                ax::type_by_ax(
                    &p,
                    a.s("name").unwrap_or(""),
                    a.s("text").unwrap_or(""),
                    a.s("role"),
                    a.b("exact").unwrap_or(false),
                    a.b("clear").unwrap_or(false),
                    target,
                )
                .await
            })
            .await
        }
        "handle_dialog" => {
            with_proc(pid, |p| async move {
                act::handle_dialog(
                    &p,
                    a.s("action"),
                    a.s("promptText"),
                    a.b("clear").unwrap_or(false),
                    target,
                )
                .await
            })
            .await
        }
        "assert_ui" => {
            with_proc(pid, |p| async move {
                let all = Value::Object(a.0.clone());
                let mut c = Checks::from_obj(&all, target);
                c.max_console_errors = a.i("maxConsoleErrors");
                act::assert_ui(&p, c).await
            })
            .await
        }
        "select_option" => {
            with_proc(pid, |p| async move {
                act::select_option(&p, a.s("selector").unwrap_or(""), a.s("value"), a.s("label"), target)
                    .await
            })
            .await
        }
        "act_and_verify" => with_proc(pid, |p| act_and_verify(p, a, target)).await,
        "triage" => with_proc(pid, |p| async move { Ok(act::triage(&p, target).await) }).await,
        "save_storage_state" => {
            with_proc(pid, |p| async move { act::save_storage_state(&p, a.s("path"), target).await })
                .await
        }
        "load_storage_state" => {
            with_proc(pid, |p| async move {
                act::load_storage_state(&p, a.s("path"), a.0.get("state"), target).await
            })
            .await
        }
        "fill_form" => {
            with_proc(pid, |p| async move {
                act::fill_form(
                    &p,
                    a.0.get("fields").unwrap_or(&Value::Null),
                    a.0.get("submit"),
                    a.b("waitIdle").unwrap_or(true),
                    a.0.get("expect"),
                    target,
                )
                .await
            })
            .await
        }
        "responsive_theme_matrix" => {
            with_proc(pid, |p| async move {
                let vps = a.0.get("viewports").and_then(Value::as_array).cloned().unwrap_or_default();
                act::theme_matrix(
                    &p,
                    &a.strings("themes"),
                    &vps,
                    a.b("checkOverflow").unwrap_or(true),
                    target,
                )
                .await
            })
            .await
        }
        "run_script" => Box::pin(script::run_tool(a.0)).await,
        _ => return None,
    })
}

async fn act_and_verify(p: Arc<Proc>, a: &A<'_>, target: Option<&str>) -> Result<Value> {
    if let Some(sel) = a.s("waitForSelector") {
        Box::pin(page::wait_for(
            &p,
            WaitFor {
                selector: Some(sel),
                target_id: target,
                ..Default::default()
            },
        ))
        .await?;
    }
    let action = a.0.get("action").cloned().unwrap_or(json!({}));
    let s = |k: &str| action.get(k).and_then(Value::as_str);
    let b = |k: &str| action.get(k).and_then(Value::as_bool).unwrap_or(false);
    let action_result = match (s("type").unwrap_or(""), s("selector"), s("name"), s("text")) {
        ("click", Some(sel), _, _) => Box::pin(page::click(&p, sel, target, "left")).await?,
        ("click_ax", _, Some(n), _) => {
            Box::pin(ax::click_by_ax(&p, n, s("role"), false, "left", target)).await?
        }
        ("type_text", sel, _, Some(t)) => {
            Box::pin(page::type_text(
                &p,
                t,
                sel,
                target,
                b("clear"),
                b("pressEnter"),
            ))
            .await?
        }
        ("type_ax", _, Some(n), Some(t)) => {
            Box::pin(ax::type_by_ax(
                &p,
                n,
                t,
                s("role"),
                false,
                b("clear"),
                target,
            ))
            .await?
        }
        _ => Value::Null,
    };
    let _ = Box::pin(act::wait_network_idle(&p, Some(300), None, target)).await;
    let assertion = a.0.get("assertion").cloned().unwrap_or(json!({}));
    let (assertion_result, passed) =
        match Box::pin(act::assert_ui(&p, Checks::from_obj(&assertion, target))).await {
            Ok(r) => {
                let ok = r["pass"] != false;
                (r, ok)
            }
            Err(e) => (json!({ "passed": false, "error": e.message }), false),
        };
    let mut shot_uri = None;
    if !passed {
        let out = std::env::temp_dir().join(format!("electron-verify-failure-{}.png", now_ms()));
        if let Ok(saved) = Box::pin(page::save_screenshot(
            &p,
            &out.to_string_lossy(),
            target,
            "png",
            None,
            None,
        ))
        .await
        {
            let path = saved["path"].as_str().unwrap_or("");
            shot_uri = Some(artifacts::register(
                &p.id,
                "screenshot",
                std::path::Path::new(path),
                None,
            ));
        }
    }
    Ok(Obj::new()
        .set("processId", p.id.as_str())
        .set("actionPassed", true)
        .set("actionResult", action_result)
        .set("assertionPassed", passed)
        .set("assertionResult", assertion_result)
        .opt("failureScreenshotUri", shot_uri)
        .build())
}

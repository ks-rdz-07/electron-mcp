//! Page actions beyond the core set: pointer, cookies, storage, dialogs,
//! debugger, assertions, network idle, vision, emulation, storage state,
//! forms and the theme/viewport sweep. Port of the matching functions in
//! process-manager.ts, power-tools.ts, desktop-tools.ts and
//! composite-tools.ts.

use crate::bail;
use crate::runtime::artifacts;
use crate::runtime::ax::{self, round};
use crate::runtime::cdp::Cdp;
use crate::runtime::page::{
    self, capture_screenshot, element_center, eval_value, page_target, truthy,
};
use crate::runtime::paths::validate_output_path;
use crate::runtime::process::{
    self as pm, CDP_COMMAND_TIMEOUT_MS, Proc, cdp, connect_target, ensure_monitoring, js_string,
};
use crate::runtime::secrets;
use crate::runtime::targets;
use crate::runtime::util::{Obj, Result, iso_now, now_ms, num, random_hex, sleep_ms, with_timeout};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::Instant;

fn q(s: &str) -> String {
    Value::from(s).to_string()
}

async fn tid_for(p: &Arc<Proc>, target_id: Option<&str>) -> Result<String> {
    Ok(targets::id(&page_target(p, target_id, "page").await?).to_string())
}

/// `evalPage` (power-tools): like `eval_value`, and also fails on any thrown
/// value. `None` is `undefined`.
pub async fn eval_page(p: &Arc<Proc>, tid: &str, expression: &str) -> Result<Option<Value>> {
    let r = cdp(
        p,
        tid,
        "Runtime.evaluate",
        json!({ "expression": expression, "returnByValue": true, "awaitPromise": true }),
    )
    .await?;
    if let Some(d) = r.get("exceptionDetails") {
        let msg = d["exception"]["description"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or(d["text"].as_str().filter(|s| !s.is_empty()))
            .unwrap_or("evaluate error");
        bail!("{msg}");
    }
    if r["result"]["subtype"] == "error" {
        let d = r["result"]["description"]
            .as_str()
            .filter(|s| !s.is_empty());
        bail!("{}", d.unwrap_or("evaluate error"));
    }
    Ok(r["result"].get("value").cloned())
}

/// `String(x).slice(0, n)` in UTF-16 units.
fn js_slice(s: &str, n: usize) -> String {
    let units: Vec<u16> = s.encode_utf16().take(n).collect();
    String::from_utf16_lossy(&units)
}

/// Object keys in JavaScript order: array-index keys ascending, then the rest
/// in insertion order.
pub fn js_keys(m: &Map<String, Value>) -> Vec<String> {
    let index = |k: &str| {
        (k == "0"
            || (!k.starts_with('0') && !k.is_empty() && k.bytes().all(|b| b.is_ascii_digit())))
        .then(|| k.parse::<u32>().ok())
        .flatten()
        .filter(|n| *n < u32::MAX)
    };
    let mut ints: Vec<(u32, String)> = m
        .keys()
        .filter_map(|k| index(k).map(|n| (n, k.clone())))
        .collect();
    ints.sort();
    ints.into_iter()
        .map(|(_, k)| k)
        .chain(m.keys().filter(|k| index(k).is_none()).cloned())
        .collect()
}

// ---------------------------------------------------------------------------
// Pointer

pub async fn hover(p: &Arc<Proc>, selector: &str, target_id: Option<&str>) -> Result<Value> {
    let tid = tid_for(p, target_id).await?;
    let (x, y) = element_center(p, &tid, selector).await?;
    // A move from elsewhere is what fires mouseover.
    cdp(
        p,
        &tid,
        "Input.dispatchMouseEvent",
        json!({ "type": "mouseMoved", "x": 0, "y": 0, "button": "none" }),
    )
    .await?;
    cdp(
        p,
        &tid,
        "Input.dispatchMouseEvent",
        json!({ "type": "mouseMoved", "x": x, "y": y, "button": "none" }),
    )
    .await?;
    Ok(json!({ "targetId": tid, "selector": selector, "x": x, "y": y }))
}

/// click / hover by accessibility ref: (targetId, backend id, x, y).
pub async fn ref_point(
    p: &Arc<Proc>,
    r#ref: &str,
    target_id: Option<&str>,
) -> Result<(String, i64, f64, f64)> {
    let tid = tid_for(p, target_id).await?;
    let backend = ax::resolve_ref(p, r#ref, Some(&tid)).await?;
    let (x, y) = ax::box_center(p, &tid, backend).await?;
    Ok((tid, backend, round(x), round(y)))
}

pub async fn scroll(
    p: &Arc<Proc>,
    selector: Option<&str>,
    delta_x: Option<f64>,
    delta_y: Option<f64>,
    target_id: Option<&str>,
) -> Result<Value> {
    let tid = tid_for(p, target_id).await?;
    let dx = delta_x.unwrap_or(0.0);
    let dy = delta_y.unwrap_or(if selector.is_some() { 0.0 } else { 400.0 });
    if let Some(sel) = selector
        && dx == 0.0
        && dy == 0.0
    {
        eval_value(
            p,
            &tid,
            &format!(
                "(() => {{
				const el = document.querySelector({});
				if (!el) return false;
				el.scrollIntoView({{ block: \"center\", inline: \"center\", behavior: \"instant\" }});
				return true;
			}})()",
                q(sel)
            ),
        )
        .await?;
        let (x, y) = element_center(p, &tid, sel).await?;
        return Ok(
            json!({ "targetId": tid, "selector": sel, "deltaX": 0, "deltaY": 0, "x": x, "y": y }),
        );
    }
    let (mut x, mut y) = (json!(200), json!(200));
    if let Some(sel) = selector {
        (x, y) = element_center(p, &tid, sel).await?;
        eval_value(
            p,
            &tid,
            &format!(
                "(() => {{
				const el = document.querySelector({});
				if (!el) return false;
				if (typeof el.scrollBy === \"function\") {{
					el.scrollBy({{ left: {}, top: {}, behavior: \"instant\" }});
				}}
				return el.scrollTop;
			}})()",
                q(sel),
                num(dx),
                num(dy)
            ),
        )
        .await?;
    }
    cdp(
        p,
        &tid,
        "Input.dispatchMouseEvent",
        json!({ "type": "mouseWheel", "x": x, "y": y, "deltaX": num(dx), "deltaY": num(dy) }),
    )
    .await?;
    Ok(Obj::new()
        .set("targetId", tid)
        .opt("selector", selector)
        .set("deltaX", num(dx))
        .set("deltaY", num(dy))
        .set("x", x)
        .set("y", y)
        .build())
}

pub async fn drag(
    p: &Arc<Proc>,
    from_sel: &str,
    to_sel: &str,
    target_id: Option<&str>,
    data: Option<&str>,
) -> Result<Value> {
    let tid = tid_for(p, target_id).await?;
    let (fx, fy) = element_center(p, &tid, from_sel).await?;
    let (tx, ty) = element_center(p, &tid, to_sel).await?;
    let f = |v: &Value| v.as_f64().unwrap_or(0.0);
    let mouse = |params: Value| {
        let tid = tid.clone();
        async move { cdp(p, &tid, "Input.dispatchMouseEvent", params).await }
    };
    mouse(json!({ "type": "mousePressed", "x": fx, "y": fy, "button": "left", "clickCount": 1 }))
        .await?;
    let steps = 8.0;
    for i in 1..=8 {
        let i = i as f64;
        let x = f(&fx) + (f(&tx) - f(&fx)) * i / steps;
        let y = f(&fy) + (f(&ty) - f(&fy)) * i / steps;
        mouse(json!({ "type": "mouseMoved", "x": num(x), "y": num(y), "button": "left" })).await?;
    }
    mouse(json!({ "type": "mouseReleased", "x": tx, "y": ty, "button": "left", "clickCount": 1 }))
        .await?;
    let payload = match data {
        Some(d) => d.to_string(),
        None => {
            let v = eval_value(
                p,
                &tid,
                &format!(
                    "document.querySelector({})?.textContent || \"\"",
                    q(from_sel)
                ),
            )
            .await?;
            if v.is_null() {
                String::new()
            } else {
                js_string(&v)
            }
        }
    };
    let drag_data = json!({ "items": [{ "mimeType": "text/plain", "data": payload }], "dragOperationsMask": 1 });
    for ty_ in ["dragEnter", "dragOver", "drop"] {
        // Older targets have no Input.dispatchDragEvent; the DOM events below still deliver dataTransfer.
        if cdp(
            p,
            &tid,
            "Input.dispatchDragEvent",
            json!({ "type": ty_, "x": tx, "y": ty, "data": drag_data }),
        )
        .await
        .is_err()
        {
            break;
        }
    }
    let html5 = truthy(
        &eval_value(
            p,
            &tid,
            &format!(
                "(() => {{
				const from = document.querySelector({});
				const to = document.querySelector({});
				if (!from || !to || typeof DataTransfer === \"undefined\" || typeof DragEvent === \"undefined\") return false;
				const dt = new DataTransfer();
				dt.setData(\"text/plain\", {});
				dt.effectAllowed = \"copy\";
				const fire = (el, type) => el.dispatchEvent(new DragEvent(type, {{ bubbles: true, cancelable: true, dataTransfer: dt }}));
				fire(from, \"dragstart\");
				fire(to, \"dragenter\");
				fire(to, \"dragover\");
				fire(to, \"drop\");
				fire(from, \"dragend\");
				return true;
			}})()",
                q(from_sel),
                q(to_sel),
                q(&payload)
            ),
        )
        .await?,
    );
    Ok(json!({
        "targetId": tid,
        "fromSelector": from_sel,
        "toSelector": to_sel,
        "from": { "x": fx, "y": fy },
        "to": { "x": tx, "y": ty },
        "data": payload,
        "html5": html5,
    }))
}

// ---------------------------------------------------------------------------
// Cookies and storage

pub async fn get_cookies(p: &Arc<Proc>, urls: &[String], target_id: Option<&str>) -> Result<Value> {
    let tid = tid_for(p, target_id).await?;
    cdp(p, &tid, "Network.enable", json!({})).await?;
    let params = if urls.is_empty() {
        json!({})
    } else {
        json!({ "urls": urls })
    };
    let r = cdp(p, &tid, "Network.getCookies", params).await?;
    Ok(json!({ "targetId": tid, "cookies": r.get("cookies").cloned().unwrap_or(json!([])) }))
}

/// `url` defaults to the page location when neither url nor domain is set.
async fn cookie_url(p: &Arc<Proc>, tid: &str, c: &mut Map<String, Value>) -> Result<()> {
    let set = |k: &str| {
        c.get(k)
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
    };
    if set("url") || set("domain") {
        return Ok(());
    }
    let href = eval_value(p, tid, "location.href").await?;
    let href = if href.is_null() {
        String::new()
    } else {
        js_string(&href)
    };
    if href.is_empty() || href == "about:blank" {
        bail!("Provide cookie.url or cookie.domain (page has no URL)");
    }
    c.insert("url".into(), Value::from(href));
    Ok(())
}

pub async fn set_cookie(
    p: &Arc<Proc>,
    mut cookie: Map<String, Value>,
    target_id: Option<&str>,
) -> Result<Value> {
    let tid = tid_for(p, target_id).await?;
    cdp(p, &tid, "Network.enable", json!({})).await?;
    cookie_url(p, &tid, &mut cookie).await?;
    let r = cdp(p, &tid, "Network.setCookie", Value::Object(cookie)).await?;
    Ok(json!({ "targetId": tid, "success": truthy(&r["success"]) }))
}

pub async fn delete_cookie(
    p: &Arc<Proc>,
    mut cookie: Map<String, Value>,
    target_id: Option<&str>,
) -> Result<Value> {
    let tid = tid_for(p, target_id).await?;
    cdp(p, &tid, "Network.enable", json!({})).await?;
    let name = cookie.get("name").cloned().unwrap_or(Value::Null);
    cookie_url(p, &tid, &mut cookie).await?;
    cdp(p, &tid, "Network.deleteCookies", Value::Object(cookie)).await?;
    Ok(json!({ "targetId": tid, "name": name }))
}

pub async fn get_storage(p: &Arc<Proc>, kind: &str, target_id: Option<&str>) -> Result<Value> {
    let tid = tid_for(p, target_id).await?;
    let entries = eval_value(
        p,
        &tid,
        &format!(
            "(() => {{
			const store = window[{}];
			if (!store) return {{}};
			const out = {{}};
			for (let i = 0; i < store.length; i++) {{
				const key = store.key(i);
				if (key != null) out[key] = store.getItem(key);
			}}
			return out;
		}})()",
            q(kind)
        ),
    )
    .await?;
    let entries = if entries.is_null() {
        json!({})
    } else {
        entries
    };
    Ok(json!({ "targetId": tid, "kind": kind, "entries": entries }))
}

pub async fn set_storage(
    p: &Arc<Proc>,
    kind: &str,
    entries: &Map<String, Value>,
    clear: bool,
    target_id: Option<&str>,
) -> Result<Value> {
    let tid = tid_for(p, target_id).await?;
    eval_value(
        p,
        &tid,
        &format!(
            "(() => {{
			const store = window[{k}];
			if (!store) throw new Error({k} + ' unavailable');
			if ({clear}) store.clear();
			const entries = {e};
			for (const [k, v] of Object.entries(entries)) store.setItem(k, String(v));
			return true;
		}})()",
            k = q(kind),
            e = Value::Object(entries.clone())
        ),
    )
    .await?;
    Ok(json!({ "targetId": tid, "kind": kind, "keys": js_keys(entries) }))
}

pub fn clear_buffers(p: &Proc, what: &[&str]) -> Value {
    let mut st = p.st.lock().unwrap();
    let mut cleared = Vec::new();
    for w in ["console", "network", "logs", "ipc", "audits"] {
        if !what.contains(&w) {
            continue;
        }
        match w {
            "console" => st.console.clear(),
            "network" => st.network.clear(),
            "logs" => st.logs.clear(),
            "ipc" => st.ipc.clear(),
            _ => st.audits.clear(),
        }
        cleared.push(w);
    }
    json!({ "cleared": cleared })
}

// ---------------------------------------------------------------------------
// Overlay, select, assertions

pub async fn highlight(
    p: &Arc<Proc>,
    selector: &str,
    duration_ms: Option<i64>,
    target_id: Option<&str>,
) -> Result<Value> {
    let tid = tid_for(p, target_id).await?;
    cdp(p, &tid, "DOM.enable", json!({})).await?;
    let doc = cdp(
        p,
        &tid,
        "DOM.getDocument",
        json!({ "depth": 0, "pierce": true }),
    )
    .await?;
    let Some(root) = doc["root"]["nodeId"].as_i64().filter(|n| *n != 0) else {
        bail!("DOM.getDocument returned no root");
    };
    let queried = cdp(
        p,
        &tid,
        "DOM.querySelector",
        json!({ "nodeId": root, "selector": selector }),
    )
    .await?;
    let Some(node) = queried["nodeId"].as_i64().filter(|n| *n != 0) else {
        bail!("No node for selector {selector}");
    };
    let _ = cdp(
        p,
        &tid,
        "DOM.scrollIntoViewIfNeeded",
        json!({ "nodeId": node }),
    )
    .await;
    cdp(p, &tid, "Overlay.enable", json!({})).await?;
    cdp(
        p,
        &tid,
        "Overlay.highlightNode",
        json!({
            "nodeId": node,
            "highlightConfig": {
                "showInfo": true,
                "contentColor": { "r": 16, "g": 185, "b": 129, "a": 0.35 },
                "borderColor": { "r": 15, "g": 118, "b": 110, "a": 0.9 },
            },
        }),
    )
    .await?;
    let duration = duration_ms.unwrap_or(0).clamp(0, 5000);
    if duration > 0 {
        sleep_ms(duration as u64).await;
        let _ = cdp(p, &tid, "Overlay.hideHighlight", json!({})).await;
    }
    Ok(json!({
        "processId": p.id,
        "targetId": tid,
        "selector": selector,
        "nodeId": node,
        "hidden": duration > 0,
    }))
}

pub async fn select_option(
    p: &Arc<Proc>,
    selector: &str,
    value: Option<&str>,
    label: Option<&str>,
    target_id: Option<&str>,
) -> Result<Value> {
    let (value, label) = (value.unwrap_or(""), label.unwrap_or(""));
    if value.is_empty() && label.is_empty() {
        bail!("select_option needs value or label");
    }
    let tid = tid_for(p, target_id).await?;
    let expression = format!(
        "(() => {{
			const el = document.querySelector({});
			if (!el || String(el.tagName).toUpperCase() !== \"SELECT\") {{
				return {{ ok: false, error: \"Selector is not a <select>\" }};
			}}
			const wantValue = {};
			const wantLabel = {};
			const option = [...el.options].find((item) =>
				(wantValue && item.value === wantValue) ||
				(wantLabel && (item.label === wantLabel || item.text === wantLabel))
			);
			if (!option) return {{ ok: false, error: \"No matching option\" }};
			el.value = option.value;
			el.dispatchEvent(new Event(\"input\", {{ bubbles: true }}));
			el.dispatchEvent(new Event(\"change\", {{ bubbles: true }}));
			return {{ ok: true, value: el.value, label: option.label || option.text }};
		}})()",
        q(selector),
        q(value),
        q(label)
    );
    let r = cdp(
        p,
        &tid,
        "Runtime.evaluate",
        json!({ "expression": expression, "returnByValue": true }),
    )
    .await?;
    let v = &r["result"]["value"];
    if !truthy(&v["ok"]) || v["value"].is_null() {
        let e = v["error"].as_str().filter(|s| !s.is_empty());
        bail!("{}", e.unwrap_or("select_option failed"));
    }
    let label = v["label"].as_str().filter(|s| !s.is_empty()).unwrap_or("");
    Ok(json!({ "targetId": tid, "value": v["value"], "label": label }))
}

#[derive(Default)]
pub struct Checks<'a> {
    pub url_includes: Option<&'a str>,
    pub title_includes: Option<&'a str>,
    pub text_includes: Option<&'a str>,
    pub selector: Option<&'a str>,
    pub selector_hidden: Option<&'a str>,
    pub max_console_errors: Option<i64>,
    pub expression: Option<&'a str>,
    pub target_id: Option<&'a str>,
}

impl<'a> Checks<'a> {
    /// The assertion keys of an `assertion` / `expect` object.
    pub fn from_obj(o: &'a Value, target_id: Option<&'a str>) -> Checks<'a> {
        let s = |k: &str| o.get(k).and_then(Value::as_str);
        Checks {
            url_includes: s("urlIncludes"),
            title_includes: s("titleIncludes"),
            text_includes: s("textIncludes"),
            selector: s("selector"),
            selector_hidden: s("selectorHidden"),
            max_console_errors: None,
            expression: s("expression"),
            target_id,
        }
    }
}

fn check(name: &str, ok: bool, detail: Option<String>) -> Value {
    Obj::new()
        .set("name", name)
        .set("ok", ok)
        .opt("detail", detail)
        .build()
}

pub async fn assert_ui(p: &Arc<Proc>, c: Checks<'_>) -> Result<Value> {
    ensure_monitoring(p, None).await;
    pm::update_targets(p, false, 500).await?;
    let info = page::page_info(p, c.target_id).await?;
    let tid = info["targetId"].as_str().unwrap_or("").to_string();
    let field = |k: &str| info[k].as_str().unwrap_or("").to_string();
    let mut checks = Vec::new();
    if let Some(want) = c.url_includes {
        let url = field("url");
        checks.push(check("urlIncludes", url.contains(want), Some(url)));
    }
    if let Some(want) = c.title_includes {
        let title = field("title");
        checks.push(check("titleIncludes", title.contains(want), Some(title)));
    }
    if let Some(want) = c.text_includes {
        checks.push(
            match eval_page(p, &tid, "document.body ? document.body.innerText : ''").await {
                Ok(v) => {
                    let text = v
                        .filter(|v| !v.is_null())
                        .map(|v| js_string(&v))
                        .unwrap_or_default();
                    check(
                        "textIncludes",
                        text.contains(want),
                        Some(js_slice(&text, 300)),
                    )
                }
                Err(e) => check("textIncludes", false, Some(e.message)),
            },
        );
    }
    for (name, sel, want_found) in [
        ("selector", c.selector, true),
        ("selectorHidden", c.selector_hidden, false),
    ] {
        if let Some(sel) = sel {
            checks.push(
                match eval_page(p, &tid, &format!("!!document.querySelector({})", q(sel))).await {
                    Ok(v) => {
                        let found = v.as_ref().is_some_and(truthy);
                        check(name, found == want_found, Some(sel.to_string()))
                    }
                    Err(e) => check(name, false, Some(e.message)),
                },
            );
        }
    }
    if let Some(max) = c.max_console_errors {
        let errors = p
            .console()
            .iter()
            .filter(|m| m.level == "error" || m.source == "exception")
            .count();
        checks.push(check(
            "maxConsoleErrors",
            errors as i64 <= max,
            Some(errors.to_string()),
        ));
    }
    if let Some(expr) = c.expression {
        checks.push(match eval_page(p, &tid, expr).await {
            Ok(v) => check(
                "expression",
                v.as_ref().is_some_and(truthy),
                v.map(|v| js_slice(&v.to_string(), 200)),
            ),
            Err(e) => check("expression", false, Some(e.message)),
        });
    }
    if checks.is_empty() {
        bail!("assert_ui needs at least one check");
    }
    let pass = checks.iter().all(|c| c["ok"] == true);
    Ok(json!({ "processId": p.id, "targetId": tid, "pass": pass, "checks": checks }))
}

// ---------------------------------------------------------------------------
// Network idle, vision, emulation

/// Requests whose latest event is still `request` or `response`.
pub fn count_in_flight(entries: &[&Value]) -> usize {
    let mut last: Vec<(String, String)> = Vec::new();
    for e in entries {
        let Some(id) = e["requestId"].as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        let ev = e["event"].as_str().unwrap_or("").to_string();
        match last.iter_mut().find(|(k, _)| k == id) {
            Some(slot) => slot.1 = ev,
            None => last.push((id.to_string(), ev)),
        }
    }
    last.iter()
        .filter(|(_, ev)| ev == "request" || ev == "response")
        .count()
}

pub async fn wait_network_idle(
    p: &Arc<Proc>,
    idle_ms: Option<u64>,
    timeout_ms: Option<u64>,
    target_id: Option<&str>,
) -> Result<Value> {
    ensure_monitoring(p, None).await;
    let idle = idle_ms.unwrap_or(500).clamp(50, 10_000);
    let timeout = timeout_ms.unwrap_or(8_000).clamp(idle, 30_000);
    let started = Instant::now();
    let snapshot = || {
        let st = p.st.lock().unwrap();
        let entries: Vec<&Value> = st
            .network
            .iter()
            .filter(|e| target_id.is_none_or(|t| e["targetId"] == t))
            .collect();
        (entries.len(), count_in_flight(&entries))
    };
    let (mut last_count, mut last_change) = (usize::MAX, Instant::now());
    while (started.elapsed().as_millis() as u64) < timeout {
        let (count, in_flight) = snapshot();
        if count != last_count {
            last_count = count;
            last_change = Instant::now();
        }
        if in_flight == 0 && last_change.elapsed().as_millis() as u64 >= idle {
            return Ok(json!({
                "processId": p.id,
                "idle": true,
                "waitedMs": started.elapsed().as_millis() as u64,
                "requests": count,
                "inFlight": 0,
            }));
        }
        sleep_ms(50).await;
    }
    let (count, in_flight) = snapshot();
    bail!("Network not idle after {timeout}ms ({in_flight} in flight, {count} buffered)")
}

fn failed_network(e: &Value) -> bool {
    e["event"] == "failed" || e["status"].as_f64().is_some_and(|s| s >= 400.0)
}

fn tail<T: Clone>(v: &[T], n: usize) -> Vec<T> {
    v[v.len().saturating_sub(n)..].to_vec()
}

pub struct Vision {
    pub report: Value,
    pub image: Option<String>,
}

pub async fn vision(
    p: &Arc<Proc>,
    target_id: Option<&str>,
    include_screenshot: bool,
) -> Result<Vision> {
    ensure_monitoring(p, None).await;
    let tid = tid_for(p, target_id).await?;
    let page = with_timeout(
        page::page_info(p, Some(&tid)),
        CDP_COMMAND_TIMEOUT_MS,
        "vision/page_info",
    )
    .await;
    let (st_name, pid, port) = (p.name.clone(), p.pid, p.debug_port);
    let (errors, failed, audits, windows) = {
        let st = p.st.lock().unwrap();
        let errors: Vec<Value> = st
            .console
            .iter()
            .filter(|m| m.level == "error" || m.level == "assert" || m.source == "exception")
            .map(|m| serde_json::to_value(m).unwrap_or_default())
            .collect();
        let failed: Vec<Value> = st
            .network
            .iter()
            .filter(|e| failed_network(e))
            .cloned()
            .collect();
        let windows: Vec<Value> = st
            .targets
            .clone()
            .unwrap_or_default()
            .iter()
            .filter(|t| targets::ty(t) == "page")
            .map(|t| {
                Obj::new()
                    .opt("id", t.get("id").cloned())
                    .opt("title", t.get("title").cloned())
                    .opt("url", t.get("url").cloned())
                    .build()
            })
            .collect();
        (
            tail(&errors, 20),
            tail(&failed, 20),
            st.audits.clone(),
            windows,
        )
    };
    let mut out = Obj::new()
        .set("processId", p.id.as_str())
        .set("name", st_name)
        .set("status", p.status())
        .opt("pid", pid)
        .opt("debugPort", port);
    out = match &page {
        Ok(v) => out.set("page", v.clone()),
        Err(e) => out
            .set("page", Value::Null)
            .set("pageError", e.message.clone()),
    };
    out = out
        .set("windows", windows)
        .set("consoleErrors", errors)
        .set("networkFailures", failed)
        .set("auditIssueCount", audits.len())
        .set("recentAuditIssues", tail(&audits, 10));
    let mut image = None;
    if include_screenshot {
        match with_timeout(
            capture_screenshot(p, Some(&tid), "png", None, None),
            CDP_COMMAND_TIMEOUT_MS,
            "vision/screenshot",
        )
        .await
        {
            Ok(shot) => {
                out = out.set(
                    "screenshot",
                    json!({
                        "targetId": shot.target_id,
                        "mimeType": shot.mime_type,
                        "base64Length": shot.data.len(),
                        "data": shot.data,
                    }),
                );
                image = Some(shot.data);
            }
            Err(e) => out = out.set("screenshotError", e.message),
        }
    }
    Ok(Vision {
        report: out.build(),
        image,
    })
}

async fn emulate_clear(p: &Arc<Proc>, tid: &str) {
    for (m, params) in [
        ("Emulation.clearDeviceMetricsOverride", json!({})),
        ("Emulation.clearGeolocationOverride", json!({})),
        ("Emulation.setUserAgentOverride", json!({ "userAgent": "" })),
        ("Emulation.setEmulatedMedia", json!({ "media": "" })),
    ] {
        let _ = cdp(p, tid, m, params).await;
    }
}

pub async fn theme_matrix(
    p: &Arc<Proc>,
    themes: &[String],
    viewports: &[Value],
    check_overflow: bool,
    target_id: Option<&str>,
) -> Result<Value> {
    let tid = tid_for(p, target_id).await?;
    let themes: Vec<String> = if themes.is_empty() {
        vec!["light".into(), "dark".into()]
    } else {
        themes.to_vec()
    };
    let viewports: Vec<Value> = if viewports.is_empty() {
        vec![
            json!({ "width": 800, "height": 600, "name": "compact" }),
            json!({ "width": 1280, "height": 800, "name": "desktop" }),
            json!({ "width": 1920, "height": 1080, "name": "wide" }),
        ]
    } else {
        viewports.to_vec()
    };
    let mut variations = Vec::new();
    let mut issues = Vec::new();
    for theme in &themes {
        let _ = cdp(
            p,
            &tid,
            "Emulation.setEmulatedMedia",
            json!({ "media": "", "features": [{ "name": "prefers-color-scheme", "value": theme }] }),
        )
        .await;
        for vp in &viewports {
            // Re-resolves the target like emulate() does.
            let etid = tid_for(p, Some(&tid)).await?;
            cdp(
                p,
                &etid,
                "Emulation.setDeviceMetricsOverride",
                json!({ "width": vp["width"], "height": vp["height"], "deviceScaleFactor": 1, "mobile": false }),
            )
            .await?;
            let mut overflow = json!({ "hasOverflow": false, "overflowing": [] });
            if check_overflow {
                let r = cdp(
                    p,
                    &tid,
                    "Runtime.evaluate",
                    json!({ "expression": OVERFLOW_CHECK, "returnByValue": true }),
                )
                .await?;
                if let Some(v) = r["result"].get("value").filter(|v| !v.is_null()) {
                    overflow = v.clone();
                }
            }
            let has = truthy(&overflow["hasOverflow"]);
            if has {
                issues.push(format!(
                    "[{} @ {}x{}] Horizontal overflow detected (scrollWidth exceeds innerWidth).",
                    theme.to_uppercase(),
                    vp["width"],
                    vp["height"]
                ));
            }
            variations.push(json!({
                "theme": theme,
                "viewport": vp,
                "hasOverflow": overflow["hasOverflow"],
                "overflowElements": overflow["overflowing"],
            }));
        }
    }
    if let Ok(etid) = tid_for(p, Some(&tid)).await {
        emulate_clear(p, &etid).await;
    }
    let failed = variations
        .iter()
        .filter(|v| truthy(&v["hasOverflow"]))
        .count();
    Ok(json!({
        "processId": p.id,
        "totalVariations": variations.len(),
        "passedCount": variations.len() - failed,
        "failedCount": failed,
        "variations": variations,
        "results": variations,
        "issues": issues,
    }))
}

const OVERFLOW_CHECK: &str = r#"(() => {
							const doc = document.documentElement;
							const hasOverflow = doc.scrollWidth > window.innerWidth;
							const overflowing = [];
							if (hasOverflow) {
								const all = Array.from(document.querySelectorAll('*'));
								for (const el of all) {
									const r = el.getBoundingClientRect();
									if (r.right > window.innerWidth + 2) {
										overflowing.push({
											tag: el.tagName.toLowerCase(),
											id: el.id || undefined,
											className: el.className || undefined,
											right: Math.round(r.right),
											max: window.innerWidth
										});
										if (overflowing.length >= 5) break;
									}
								}
							}
							return { hasOverflow, overflowing };
						})()"#;

// ---------------------------------------------------------------------------
// Storage state

fn tmp_file(name: &str) -> PathBuf {
    std::env::temp_dir().join(name)
}

fn write_json(path: &std::path::Path, v: &Value) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(path, crate::runtime::util::pretty(v)).map_err(|e| e.to_string().into())
}

pub async fn save_storage_state(
    p: &Arc<Proc>,
    path: Option<&str>,
    target_id: Option<&str>,
) -> Result<Value> {
    let tid = tid_for(p, target_id).await?;
    let cookies_data = get_cookies(p, &[], Some(&tid)).await?;
    let cookies: Vec<Value> = cookies_data["cookies"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|c| {
            let mut o = Obj::new();
            for k in [
                "name", "value", "domain", "path", "expires", "httpOnly", "secure", "sameSite",
            ] {
                o = o.opt(k, c.get(k).cloned());
            }
            o.build()
        })
        .collect();
    let r = cdp(
        p,
        &tid,
        "Runtime.evaluate",
        json!({
            "expression": r#"(() => {
				const origins = [];
				try {
					const origin = window.location.origin;
					const local = Object.entries(localStorage || {}).map(([name, value]) => ({ name, value: String(value) }));
					const session = Object.entries(sessionStorage || {}).map(([name, value]) => ({ name, value: String(value) }));
					origins.push({ origin, localStorage: local, sessionStorage: session });
				} catch {}
				return origins;
			})()"#,
            "returnByValue": true,
            "awaitPromise": true,
        }),
    )
    .await?;
    let origins = r["result"]
        .get("value")
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or(json!([]));
    let state = json!({ "cookies": cookies, "origins": origins });
    let file = match path.filter(|p| !p.is_empty()) {
        Some(path) => validate_output_path(path)?,
        None => tmp_file(&format!(
            "storage-state-{}-{}.json",
            now_ms(),
            random_hex(3)
        )),
    };
    write_json(&file, &state)?;
    let uri = artifacts::register(&p.id, "other", &file, Some("application/json"));
    Ok(json!({
        "processId": p.id,
        "path": file.display().to_string(),
        "artifactUri": uri,
        "cookieCount": cookies.len(),
        "originCount": origins.as_array().map_or(0, Vec::len),
        "state": state,
    }))
}

pub async fn load_storage_state(
    p: &Arc<Proc>,
    path: Option<&str>,
    state: Option<&Value>,
    target_id: Option<&str>,
) -> Result<Value> {
    let state = match (state, path.filter(|p| !p.is_empty())) {
        (Some(s), _) => s.clone(),
        (None, Some(path)) => {
            let resolved = validate_output_path(path)?;
            if !resolved.exists() {
                bail!("Storage state file not found: {path}");
            }
            let text = std::fs::read_to_string(&resolved).map_err(|e| e.to_string())?;
            serde_json::from_str(&text).map_err(|e| e.to_string())?
        }
        (None, None) => bail!("Must provide either 'path' or 'state' object to loadStorageState"),
    };
    let tid = tid_for(p, target_id).await?;
    let mut restored = 0;
    for c in state["cookies"].as_array().into_iter().flatten() {
        let mut o = Obj::new();
        for k in [
            "name", "value", "domain", "path", "secure", "httpOnly", "sameSite", "expires",
        ] {
            o = o.opt(k, c.get(k).cloned());
        }
        if cdp(p, &tid, "Network.setCookie", o.build()).await.is_ok() {
            restored += 1;
        }
    }
    let mut origins = 0;
    if let Some(list) = state["origins"].as_array().filter(|a| !a.is_empty()) {
        let expression = format!(
            r#"((origins) => {{
				for (const o of origins) {{
					if (!o) continue;
					if (window.location.origin === o.origin || o.origin === "*" || window.location.origin === "null") {{
						for (const item of (o.localStorage || [])) {{
							try {{ localStorage.setItem(item.name, item.value); }} catch {{}}
						}}
						for (const item of (o.sessionStorage || [])) {{
							try {{ sessionStorage.setItem(item.name, item.value); }} catch {{}}
						}}
					}}
				}}
			}})({})"#,
            Value::Array(list.clone())
        );
        cdp(
            p,
            &tid,
            "Runtime.evaluate",
            json!({ "expression": expression, "returnByValue": true, "awaitPromise": true }),
        )
        .await?;
        origins = list.len();
    }
    Ok(json!({ "processId": p.id, "restoredCookies": restored, "restoredOrigins": origins }))
}

// ---------------------------------------------------------------------------
// Forms

/// `String(value)` for a field value (string, boolean or number).
fn value_string(v: &Value) -> String {
    match v {
        Value::Number(n) => n.as_f64().map_or(n.to_string(), |f| num(f).to_string()),
        other => js_string(other),
    }
}

/// Click an accessibility ref at its center.
async fn click_ref(p: &Arc<Proc>, r#ref: &str, tid: &str) -> Result<()> {
    let (tid, _, x, y) = ref_point(p, r#ref, Some(tid)).await?;
    ax::mouse_click(p, &tid, x, y, "left").await
}

fn is_ref(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() > 1 && (b[0] == b'e' || b[0] == b'E') && b[1..].iter().all(u8::is_ascii_digit)
}

pub async fn fill_form(
    p: &Arc<Proc>,
    fields: &Value,
    submit: Option<&Value>,
    wait_idle: bool,
    expect: Option<&Value>,
    target_id: Option<&str>,
) -> Result<Value> {
    let tid = tid_for(p, target_id).await?;
    let specs: Vec<Value> = match fields {
        Value::Array(a) => a.clone(),
        Value::Object(m) => js_keys(m)
            .into_iter()
            .map(|k| json!({ "field": k, "value": m[&k] }))
            .collect(),
        _ => Vec::new(),
    };
    let snap = Box::pin(ax::snapshot(p, None, Some(&tid), ax::DEFAULT_AX_NODES)).await?;
    let mut results = Vec::new();
    for spec in &specs {
        let key = spec["field"].as_str().unwrap_or("").trim().to_string();
        let raw = &spec["value"];
        let mut selector = spec["selector"].as_str().map(String::from);
        let mut r#ref = spec["ref"].as_str().map(String::from);
        if r#ref.is_none() && selector.is_none() && is_ref(&key) {
            r#ref = Some(key.clone());
        }
        if r#ref.is_none() && selector.is_none() && key.starts_with(['#', '.', '[', ']']) {
            selector = Some(key.clone());
        }
        if r#ref.is_none() && selector.is_none() {
            let lk = key.to_lowercase();
            let hit = snap.nodes.iter().find(|n| {
                let name = n["name"].as_str().unwrap_or("").to_lowercase();
                let role = n["role"].as_str().filter(|r| !r.is_empty());
                name == lk
                    || name.contains(&lk)
                    || role.is_some_and(|r| format!("{r} {name}").to_lowercase().contains(&lk))
            });
            r#ref = hit.and_then(|n| n["ref"].as_str()).map(String::from);
        }
        if r#ref.is_none() && selector.is_none() {
            let r = cdp(
                p,
                &tid,
                "Runtime.evaluate",
                json!({ "expression": find_field_expr(&key), "returnByValue": true }),
            )
            .await?;
            selector = r["result"]["value"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(String::from);
        }
        let identifier = r#ref.clone().or(selector.clone()).unwrap_or(key.clone());
        let mut ty = spec["type"].as_str().map(String::from);
        if ty.is_none()
            && let Some(sel) = &selector
            && let Ok(r) = cdp(
                p,
                &tid,
                "Runtime.evaluate",
                json!({ "expression": field_type_expr(sel), "returnByValue": true }),
            )
            .await
        {
            ty = r["result"]["value"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(String::from);
        }
        let ty = ty.unwrap_or_else(|| if raw.is_boolean() { "checkbox" } else { "text" }.into());
        let fallback_sel = || selector.clone().unwrap_or(format!("input[name=\"{key}\"]"));
        let mut masked = false;
        let mut shown = value_string(raw);
        match ty.as_str() {
            "select" => {
                let v = value_string(raw);
                Box::pin(select_option(
                    p,
                    &fallback_sel(),
                    Some(&v),
                    Some(&v),
                    Some(&tid),
                ))
                .await?;
            }
            "checkbox" | "radio" => {
                let want = truthy(raw);
                if let Some(r) = &r#ref {
                    if Box::pin(ax::click_by_ax(p, &key, None, false, "left", Some(&tid)))
                        .await
                        .is_err()
                    {
                        Box::pin(click_ref(p, r, &tid)).await?;
                    }
                } else {
                    cdp(
                        p,
                        &tid,
                        "Runtime.evaluate",
                        json!({ "expression": format!(
                            "(() => {{
						const el = document.querySelector({});
						if (el && el.checked !== {want}) {{
							el.click();
						}}
					}})()",
                            q(&fallback_sel())
                        ) }),
                    )
                    .await?;
                }
            }
            _ => {
                let (resolved, m) =
                    secrets::resolve_placeholders(&value_string(raw), &mut |s| p.add_secret(s))?;
                masked = m != resolved;
                shown = if masked {
                    secrets::REDACTED.into()
                } else {
                    resolved.clone()
                };
                if let Some(r) = &r#ref {
                    let backend = Box::pin(ax::resolve_ref(p, r, Some(&tid))).await?;
                    let _ = cdp(p, &tid, "DOM.focus", json!({ "backendNodeId": backend })).await;
                    cdp(p, &tid, "Input.insertText", json!({ "text": resolved })).await?;
                } else {
                    Box::pin(page::type_text(
                        p,
                        &resolved,
                        Some(&fallback_sel()),
                        Some(&tid),
                        true,
                        false,
                    ))
                    .await?;
                }
            }
        }
        results.push(json!({ "field": key, "resolvedTarget": identifier, "value": shown, "masked": masked, "type": ty }));
    }

    let mut submitted = false;
    if let Some(s) = submit.filter(|s| truthy(s)) {
        let mut target = s.as_str().unwrap_or("").to_string();
        if target.is_empty() || target == "true" {
            let r = cdp(
                p,
                &tid,
                "Runtime.evaluate",
                json!({ "expression": FIND_SUBMIT, "returnByValue": true }),
            )
            .await?;
            target = r["result"]["value"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("button[type=\"submit\"]")
                .to_string();
        }
        let clicked = if is_ref(&target) {
            Box::pin(click_ref(p, &target, &tid)).await
        } else {
            Box::pin(page::click(p, &target, Some(&tid), "left"))
                .await
                .map(|_| ())
        };
        if clicked.is_err() {
            let _ = Box::pin(ax::click_by_ax(
                p,
                &target,
                Some("button"),
                false,
                "left",
                Some(&tid),
            ))
            .await;
        }
        submitted = true;
    }

    let network_idle = wait_idle
        && Box::pin(wait_network_idle(p, Some(400), Some(3000), Some(&tid)))
            .await
            .is_ok();
    let assertion = match expect {
        Some(e) => Some(
            match Box::pin(assert_ui(p, Checks::from_obj(e, Some(&tid)))).await {
                Ok(c) => {
                    json!({ "passed": c["pass"] != false, "details": c["checks"].to_string() })
                }
                Err(err) => json!({ "passed": false, "details": err.message }),
            },
        ),
        None => None,
    };
    Ok(Obj::new()
        .set(
            "success",
            assertion.as_ref().is_none_or(|a| a["passed"] != false),
        )
        .set("processId", p.id.as_str())
        .set("filledCount", results.len())
        .set("fields", results)
        .set("submitted", submitted)
        .set("networkIdle", network_idle)
        .opt("assertion", assertion)
        .build())
}

fn find_field_expr(key: &str) -> String {
    format!(
        r#"(() => {{
						const k = {}.toLowerCase();
						// 1. label association
						for (const lbl of document.querySelectorAll('label')) {{
							if (lbl.textContent.toLowerCase().includes(k)) {{
								const forId = lbl.getAttribute('for');
								if (forId && document.getElementById(forId)) return '#' + forId;
								const nested = lbl.querySelector('input, select, textarea');
								if (nested) {{
									if (nested.id) return '#' + nested.id;
									if (nested.name) return '[name="' + nested.name + '"]';
								}}
							}}
						}}
						// 2. input by name, id, placeholder
						const inputs = Array.from(document.querySelectorAll('input, select, textarea'));
						const found = inputs.find(el =>
							(el.name && el.name.toLowerCase() === k) ||
							(el.id && el.id.toLowerCase() === k) ||
							(el.placeholder && el.placeholder.toLowerCase().includes(k)) ||
							(el.getAttribute('aria-label') && el.getAttribute('aria-label').toLowerCase().includes(k))
						);
						if (found) {{
							if (found.id) return '#' + found.id;
							if (found.name) return '[name="' + found.name + '"]';
						}}
						return null;
					}})()"#,
        q(key)
    )
}

fn field_type_expr(sel: &str) -> String {
    format!(
        "(() => {{
						const el = document.querySelector({});
						if (!el) return null;
						const tag = el.tagName.toLowerCase();
						if (tag === 'select') return 'select';
						if (tag === 'input') {{
							const t = (el.type || 'text').toLowerCase();
							if (t === 'checkbox' || t === 'radio') return t;
							if (t === 'file') return 'file';
						}}
						return 'text';
					}})()",
        q(sel)
    )
}

const FIND_SUBMIT: &str = r#"(() => {
						const sub = document.querySelector('button[type="submit"], input[type="submit"]');
						if (sub) return sub.id ? '#' + sub.id : 'button[type="submit"]';
						const btns = Array.from(document.querySelectorAll('button'));
						const hit = btns.find(b => /(submit|save|sign in|log in|continue|next)/i.test(b.textContent || ''));
						return hit ? (hit.id ? '#' + hit.id : 'button') : null;
					})()"#;

// ---------------------------------------------------------------------------
// Triage

pub async fn triage(p: &Arc<Proc>, target_id: Option<&str>) -> Value {
    if p.status() == "running" {
        ensure_monitoring(p, None).await;
    }
    let page = page::page_info(p, target_id).await.ok();
    let diagnosis = pm::diagnose(Some(&p.id)).await.ok();
    let st = p.st.lock().unwrap();
    let errors: Vec<Value> = st
        .console
        .iter()
        .filter(|m| m.level == "error")
        .map(|m| serde_json::to_value(m).unwrap_or_default())
        .collect();
    let failures: Vec<Value> = st
        .network
        .iter()
        .filter(|e| truthy(&e["failed"]) || e["status"].as_f64().is_some_and(|s| s >= 400.0))
        .cloned()
        .collect();
    let (errors, failures, audits) = (tail(&errors, 10), tail(&failures, 10), tail(&st.audits, 10));
    json!({
        "processId": p.id,
        "status": st.status,
        "page": page,
        "diagnosis": diagnosis,
        "summary": {
            "consoleErrorCount": errors.len(),
            "networkFailureCount": failures.len(),
            "auditIssueCount": audits.len(),
        },
        "consoleErrors": errors,
        "networkFailures": failures,
        "auditIssues": audits,
        // Console entries carry no stack trace, so there is nothing to resolve.
        "topExceptionResolved": null,
        "logsTail": tail(&st.logs, 20).join(""),
    })
}

// ---------------------------------------------------------------------------
// Dialogs and the debugger

struct DialogSession {
    target_id: String,
    client: Weak<Cdp>,
    /// (action, promptText)
    action: Arc<Mutex<(String, Option<String>)>>,
    seen: Arc<Mutex<Vec<Value>>>,
    task: tokio::task::JoinHandle<()>,
}

static DIALOGS: LazyLock<Mutex<HashMap<String, DialogSession>>> = LazyLock::new(Mutex::default);

pub async fn handle_dialog(
    p: &Arc<Proc>,
    action: Option<&str>,
    prompt_text: Option<&str>,
    clear: bool,
    target_id: Option<&str>,
) -> Result<Value> {
    if clear {
        let existing = DIALOGS.lock().unwrap().remove(&p.id);
        let seen = existing.map_or(Vec::new(), |s| {
            s.task.abort();
            s.seen.lock().unwrap().clone()
        });
        return Ok(json!({ "processId": p.id, "cleared": true, "seen": seen }));
    }
    let Some(action) = action else {
        bail!("handle_dialog requires action or clear:true");
    };
    let tid = tid_for(p, target_id).await?;
    ensure_monitoring(p, None).await;
    let client = connect_target(p, &tid).await?;
    let (shared, seen) = {
        let mut map = DIALOGS.lock().unwrap();
        let same = map.get(&p.id).is_some_and(|s| {
            s.target_id == tid && Weak::ptr_eq(&s.client, &Arc::downgrade(&client))
        });
        if !same {
            let prior = map.remove(&p.id);
            let seen = prior.map_or_else(Arc::default, |s| {
                s.task.abort();
                s.seen
            });
            let shared = Arc::new(Mutex::new((
                action.to_string(),
                prompt_text.map(String::from),
            )));
            let task = tokio::spawn(answer_dialogs(
                client.subscribe(),
                Arc::downgrade(&client),
                shared.clone(),
                seen.clone(),
                p.id.clone(),
            ));
            map.insert(
                p.id.clone(),
                DialogSession {
                    target_id: tid.clone(),
                    client: Arc::downgrade(&client),
                    action: shared,
                    seen,
                    task,
                },
            );
        }
        let s = &map[&p.id];
        (s.action.clone(), s.seen.clone())
    };
    *shared.lock().unwrap() = (action.to_string(), prompt_text.map(String::from));
    cdp(p, &tid, "Page.enable", json!({})).await?;
    let seen = seen.lock().unwrap().clone();
    Ok(json!({ "processId": p.id, "targetId": tid, "action": action, "seen": seen }))
}

async fn answer_dialogs(
    mut rx: tokio::sync::broadcast::Receiver<(String, Value)>,
    client: Weak<Cdp>,
    action: Arc<Mutex<(String, Option<String>)>>,
    seen: Arc<Mutex<Vec<Value>>>,
    process_id: String,
) {
    use tokio::sync::broadcast::error::RecvError;
    loop {
        let (method, params) = match rx.recv().await {
            Ok(e) => e,
            Err(RecvError::Lagged(_)) => continue,
            Err(RecvError::Closed) => return,
        };
        if method != "Page.javascriptDialogOpening" {
            continue;
        }
        {
            let mut s = seen.lock().unwrap();
            s.push(
                Obj::new()
                    .set("at", iso_now())
                    .opt("type", params.get("type").cloned())
                    .opt("message", params.get("message").cloned())
                    .opt("url", params.get("url").cloned())
                    .build(),
            );
            let excess = s.len().saturating_sub(20);
            s.drain(..excess);
        }
        let Some(c) = client.upgrade() else { return };
        let (act, prompt) = action.lock().unwrap().clone();
        let accept = act == "accept";
        let params = Obj::new()
            .set("accept", accept)
            .opt("promptText", prompt.filter(|_| accept))
            .build();
        if let Err(e) = c.send("Page.handleJavaScriptDialog", params).await {
            eprintln!(
                "[electronjs-desktop-mcp-tool:warn] [{process_id}] handle dialog failed: {e}"
            );
        }
    }
}

pub async fn pause(p: &Arc<Proc>, target_id: Option<&str>) -> Result<(String, Value)> {
    let tid = tid_for(p, target_id).await?;
    let client = connect_target(p, &tid).await?;
    with_timeout(
        client.send("Debugger.enable", json!({})),
        20_000,
        "Debugger.enable",
    )
    .await?;
    let mut rx = client.subscribe();
    with_timeout(
        client.send("Debugger.pause", json!({})),
        20_000,
        "Debugger.pause",
    )
    .await?;
    // Idle pages never hit a JS statement: kick the event loop so the pause lands.
    let kick = client.clone();
    tokio::spawn(async move {
        let _ = kick
            .send(
                "Runtime.evaluate",
                json!({ "expression": "void 0", "returnByValue": true }),
            )
            .await;
    });
    let event = with_timeout(
        async {
            loop {
                match rx.recv().await {
                    Ok((m, params)) if m == "Debugger.paused" => return Ok(params),
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => return Err("WebSocket is not open: readyState 3 (CLOSED)".into()),
                }
            }
        },
        10_000,
        "Debugger.paused event",
    )
    .await?;
    Ok((tid, event))
}

pub async fn resume(p: &Arc<Proc>, target_id: Option<&str>) -> Result<(String, Value)> {
    let tid = tid_for(p, target_id).await?;
    cdp(p, &tid, "Debugger.enable", json!({})).await?;
    let result = cdp(p, &tid, "Debugger.resume", json!({})).await?;
    // Detach so later screenshots and input are not blocked by an open Debugger session.
    let _ = cdp(p, &tid, "Debugger.disable", json!({})).await;
    Ok((tid, result))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_flight_counts_requests_without_a_final_event() {
        let e = [
            json!({ "requestId": "1", "event": "request" }),
            json!({ "requestId": "1", "event": "finished" }),
            json!({ "requestId": "2", "event": "request" }),
            json!({ "requestId": "3", "event": "response" }),
            json!({ "requestId": "", "event": "request" }),
        ];
        assert_eq!(count_in_flight(&e.iter().collect::<Vec<_>>()), 2);
    }

    #[test]
    fn keys_follow_javascript_order() {
        let m: Map<String, Value> =
            serde_json::from_str(r#"{"b":1,"10":1,"a":1,"2":1,"01":1}"#).unwrap();
        assert_eq!(js_keys(&m), ["2", "10", "b", "a", "01"]);
    }

    #[test]
    fn refs_and_slices() {
        assert!(is_ref("e12") && is_ref("E1") && !is_ref("e") && !is_ref("e1x"));
        assert_eq!(js_slice("héllo", 2), "hé");
        assert_eq!(value_string(&json!(1.0)), "1");
        assert_eq!(value_string(&json!(true)), "true");
    }
}

//! Page actions over CDP: evaluate, screenshot, DOM, navigation, input and
//! waiting. Port of the matching functions in process-manager.ts.

use crate::bail;
use crate::runtime::paths::validate_output_path;
use crate::runtime::process::{Proc, cdp, ensure_monitoring, execute, invalidate, update_targets};
use crate::runtime::secrets;
use crate::runtime::targets::{self, Target, pick_page};
use crate::runtime::util::{Error, Obj, Result, now_ms, num, sleep_ms, with_timeout};
use base64::Engine;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Instant;

/// Refresh targets, then pick one the way `pickPageTarget` does.
pub async fn page_target(p: &Arc<Proc>, target_id: Option<&str>, role: &str) -> Result<Target> {
    update_targets(p, false, 500).await?;
    let ts = p.targets();
    pick_page(&ts, &p.id, target_id, role).cloned()
}

fn q(s: &str) -> String {
    Value::from(s).to_string()
}

pub async fn eval_value(p: &Arc<Proc>, target_id: &str, expression: &str) -> Result<Value> {
    let r = cdp(
        p,
        target_id,
        "Runtime.evaluate",
        json!({ "expression": expression, "returnByValue": true, "awaitPromise": true }),
    )
    .await?;
    let result = &r["result"];
    if result["subtype"] == "error" {
        let d = result["description"].as_str().filter(|d| !d.is_empty());
        bail!("{}", d.unwrap_or("evaluate error"));
    }
    Ok(result.get("value").cloned().unwrap_or(Value::Null))
}

pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// Close this target's sockets and reattach monitoring: Chromium allows one
/// debugger session per target for some operations, and a wedged socket
/// must not be reused.
async fn reset_page_socket(p: &Arc<Proc>, target_id: &str) {
    invalidate(p, target_id);
    ensure_monitoring(p, Some(target_id)).await;
}

pub struct Shot {
    pub target_id: String,
    pub mime_type: &'static str,
    pub data: String,
    pub clip: Option<Value>,
}

pub async fn capture_screenshot(
    p: &Arc<Proc>,
    target_id: Option<&str>,
    format: &str,
    quality: Option<i64>,
    selector: Option<&str>,
) -> Result<Shot> {
    let target = page_target(p, target_id, "page").await?;
    let tid = targets::id(&target).to_string();
    if tid.is_empty() {
        bail!("No page target available for screenshot");
    }
    reset_page_socket(p, &tid).await;

    let mut clip = None;
    let mut clip_meta: Option<Obj> = None;
    if let Some(sel) = selector {
        let b = eval_value(
            p,
            &tid,
            &format!(
                "(() => {{
				const el = document.querySelector({});
				if (!el) return null;
				const r = el.getBoundingClientRect();
				if (r.width <= 0 || r.height <= 0) return null;
				return {{ x: r.x, y: r.y, width: r.width, height: r.height,
					viewportWidth: window.innerWidth, viewportHeight: window.innerHeight,
					scale: window.devicePixelRatio || 1 }};
			}})()",
                q(sel)
            ),
        )
        .await?;
        if b.is_null() {
            bail!("No visible element matched selector for screenshot clip: {sel}");
        }
        let f = |k: &str| b[k].as_f64().unwrap_or(0.0);
        let (x, y, w, h, vw, vh) = (
            f("x"),
            f("y"),
            f("width"),
            f("height"),
            f("viewportWidth"),
            f("viewportHeight"),
        );
        let (left, top) = (x.max(0.0), y.max(0.0));
        let (right, bottom) = (vw.min(x + w), vh.min(y + h));
        if right <= left || bottom <= top {
            bail!(
                "Element matched by {sel} is outside the viewport (rect {},{} {}x{}; viewport {}x{}). Scroll it into view before capturing.",
                js_round(x),
                js_round(y),
                js_round(w),
                js_round(h),
                num(vw),
                num(vh)
            );
        }
        let truncated = left > x || top > y || right < x + w || bottom < y + h;
        clip = Some(
            json!({ "x": num(left), "y": num(top), "width": num(right - left), "height": num(bottom - top), "scale": 1 }),
        );
        let mut meta = Obj::new()
            .set("x", num(left))
            .set("y", num(top))
            .set("width", num(right - left))
            .set("height", num(bottom - top))
            .set("selector", sel);
        if truncated {
            meta = meta
                .set("truncated", true)
                .set("elementWidth", js_round(w))
                .set("elementHeight", js_round(h));
        }
        clip_meta = Some(meta);
    }

    let mut base = Obj::new().set("format", format);
    if format == "jpeg"
        && let Some(q) = quality.filter(|q| *q != 0)
    {
        base = base.set("quality", q);
    }
    let base = base.opt("clip", clip.clone()).build();
    let timeout = if clip.is_some() { 10_000 } else { 8_000 };
    let try_capture = |from_surface: bool| {
        let mut params = base.clone();
        params["fromSurface"] = from_surface.into();
        let label = format!("Page.captureScreenshot(fromSurface={from_surface})");
        let (p, tid) = (p.clone(), tid.clone());
        async move {
            let r = with_timeout(
                execute(&p, &tid, "Page.captureScreenshot", params, 20_000),
                timeout,
                &label,
            )
            .await;
            match r {
                // CDP reports an internal error instead of a timeout; treat it as one so we retry.
                Err(Error {
                    code: Some(-32603), ..
                }) => Err(Error::from(format!("{label} timed out"))),
                other => other,
            }
        }
    };

    // fromSurface: false ignores `clip` and returns the whole window, so try
    // true first and report a fallback capture as not clipped.
    let mut clip_applied = true;
    let first = match try_capture(true).await {
        Ok(r) => Ok(r),
        Err(e) => {
            eprintln!(
                "[electronjs-desktop-mcp-tool:warn] [{}] screenshot fromSurface=true failed, retrying without: {e}",
                p.id
            );
            reset_page_socket(p, &tid).await;
            if clip.is_some() {
                clip_applied = false;
            }
            try_capture(false).await
        }
    };
    let result = match first {
        Ok(r) => r,
        Err(e) => {
            eprintln!(
                "[electronjs-desktop-mcp-tool:warn] [{}] screenshot failed, one more reconnect: {e}",
                p.id
            );
            reset_page_socket(p, &tid).await;
            let r = try_capture(clip.is_none()).await?;
            if clip.is_some() {
                clip_applied = false;
            }
            r
        }
    };
    let clip_out = clip_meta.map(|m| {
        if clip_applied {
            m
        } else {
            m.set("applied", false)
        }
        .build()
    });
    Ok(Shot {
        target_id: tid,
        mime_type: if format == "jpeg" {
            "image/jpeg"
        } else {
            "image/png"
        },
        data: result["data"].as_str().unwrap_or("").to_string(),
        clip: clip_out,
    })
}

/// `Math.round` for display.
fn js_round(f: f64) -> Value {
    num((f + 0.5).floor())
}

pub async fn save_screenshot(
    p: &Arc<Proc>,
    file_path: &str,
    target_id: Option<&str>,
    format: &str,
    quality: Option<i64>,
    selector: Option<&str>,
) -> Result<Value> {
    let shot = capture_screenshot(p, target_id, format, quality, selector).await?;
    let resolved = validate_output_path(file_path)?;
    if let Some(dir) = resolved.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&shot.data)
        .map_err(|e| e.to_string())?;
    std::fs::write(&resolved, &bytes).map_err(|e| e.to_string())?;
    Ok(Obj::new()
        .set("targetId", shot.target_id)
        .set("path", resolved.display().to_string())
        .set("bytes", bytes.len())
        .set("mimeType", shot.mime_type)
        .opt("clip", shot.clip)
        .build())
}

pub async fn outer_html(
    p: &Arc<Proc>,
    selector: Option<&str>,
    target_id: Option<&str>,
) -> Result<(String, String)> {
    let target = page_target(p, target_id, "page").await?;
    let tid = targets::id(&target).to_string();
    let expression = match selector {
        Some(s) => format!(
            "(() => {{ const el = document.querySelector({}); return el ? el.outerHTML : null; }})()",
            q(s)
        ),
        None => "document.documentElement.outerHTML".into(),
    };
    let r = cdp(
        p,
        &tid,
        "Runtime.evaluate",
        json!({ "expression": expression, "returnByValue": true, "awaitPromise": true }),
    )
    .await?;
    match r["result"]["value"].as_str() {
        Some(html) => Ok((tid, html.to_string())),
        None => match selector {
            Some(s) => bail!("No element matched selector: {s}"),
            None => bail!("Could not read document HTML"),
        },
    }
}

pub async fn page_info(p: &Arc<Proc>, target_id: Option<&str>) -> Result<Value> {
    let target = page_target(p, target_id, "page").await?;
    let tid = targets::id(&target).to_string();
    let info = eval_value(
        p,
        &tid,
        "({ url: location.href, title: document.title, readyState: document.readyState, userAgent: navigator.userAgent })",
    )
    .await?;
    Ok(Obj::new().set("targetId", tid).extend(&info).build())
}

pub async fn navigate(
    p: &Arc<Proc>,
    url: &str,
    target_id: Option<&str>,
    wait: bool,
    timeout_ms: u64,
) -> Result<Value> {
    let target = page_target(p, target_id, "page").await?;
    let tid = targets::id(&target).to_string();
    cdp(p, &tid, "Page.enable", json!({})).await?;
    cdp(p, &tid, "Page.navigate", json!({ "url": url })).await?;
    if wait {
        let started = Instant::now();
        let mut loaded = false;
        while (started.elapsed().as_millis() as u64) < timeout_ms {
            let ready = eval_value(p, &tid, "document.readyState").await?;
            if ready == "complete" || ready == "interactive" {
                loaded = true;
                break;
            }
            sleep_ms(150).await;
        }
        if !loaded {
            bail!("navigate to {url} timed out after {timeout_ms}ms waiting for page load");
        }
    }
    let info = page_info(p, Some(&tid)).await?;
    Ok(json!({ "targetId": tid, "url": info["url"], "title": info["title"] }))
}

pub async fn element_center(p: &Arc<Proc>, tid: &str, selector: &str) -> Result<(Value, Value)> {
    let b = eval_value(
        p,
        tid,
        &format!(
            "(() => {{
			const el = document.querySelector({});
			if (!el) return null;
			if (typeof el.scrollIntoView === \"function\") {{
				el.scrollIntoView({{ block: \"center\", inline: \"center\", behavior: \"instant\" }});
			}}
			const r = el.getBoundingClientRect();
			if (r.width <= 0 || r.height <= 0) return null;
			return {{ x: r.left + r.width / 2, y: r.top + r.height / 2 }};
		}})()",
            q(selector)
        ),
    )
    .await?;
    if b.is_null() {
        bail!("No visible element for selector: {selector}");
    }
    Ok((b["x"].clone(), b["y"].clone()))
}

pub async fn click(
    p: &Arc<Proc>,
    selector: &str,
    target_id: Option<&str>,
    button: &str,
) -> Result<Value> {
    let target = page_target(p, target_id, "page").await?;
    let tid = targets::id(&target).to_string();
    let (x, y) = element_center(p, &tid, selector).await?;
    for ty in ["mousePressed", "mouseReleased"] {
        cdp(
            p,
            &tid,
            "Input.dispatchMouseEvent",
            json!({ "type": ty, "x": x, "y": y, "button": button, "clickCount": 1 }),
        )
        .await?;
    }
    Ok(json!({ "targetId": tid, "selector": selector, "x": x, "y": y }))
}

async fn press_enter(p: &Arc<Proc>, tid: &str) -> Result<()> {
    for ty in ["keyDown", "keyUp"] {
        cdp(
            p,
            tid,
            "Input.dispatchKeyEvent",
            json!({ "type": ty, "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13 }),
        )
        .await?;
    }
    Ok(())
}

pub async fn type_text(
    p: &Arc<Proc>,
    text: &str,
    selector: Option<&str>,
    target_id: Option<&str>,
    clear: bool,
    press_enter_after: bool,
) -> Result<Value> {
    // `{{secret:NAME}}` resolves here too, and the reply shows it masked.
    let (text, masked) = secrets::resolve_placeholders(text, &mut |s| p.add_secret(s))?;
    let target = page_target(p, target_id, "page").await?;
    let tid = targets::id(&target).to_string();
    if let Some(sel) = selector {
        click(p, sel, Some(&tid), "left").await?;
        if clear {
            eval_value(
                p,
                &tid,
                &format!(
                    "(() => {{
					const el = document.querySelector({});
					if (!el) return false;
					if ('value' in el) el.value = '';
					el.textContent = '';
					el.dispatchEvent(new Event('input', {{ bubbles: true }}));
					return true;
				}})()",
                    q(sel)
                ),
            )
            .await?;
        }
    }
    cdp(p, &tid, "Input.insertText", json!({ "text": text })).await?;
    if press_enter_after {
        press_enter(p, &tid).await?;
    }
    Ok(json!({ "targetId": tid, "typed": masked }))
}

/// (key, code, windowsVirtualKeyCode, text) for named keys.
fn key_map(key: &str) -> Option<(&'static str, &'static str, i64, Option<&'static str>)> {
    Some(match key {
        "Enter" => ("Enter", "Enter", 13, Some("\r")),
        "Escape" => ("Escape", "Escape", 27, None),
        "Tab" => ("Tab", "Tab", 9, None),
        "Backspace" => ("Backspace", "Backspace", 8, None),
        "Delete" => ("Delete", "Delete", 46, None),
        "ArrowLeft" => ("ArrowLeft", "ArrowLeft", 37, None),
        "ArrowRight" => ("ArrowRight", "ArrowRight", 39, None),
        "ArrowUp" => ("ArrowUp", "ArrowUp", 38, None),
        "ArrowDown" => ("ArrowDown", "ArrowDown", 40, None),
        "Home" => ("Home", "Home", 36, None),
        "End" => ("End", "End", 35, None),
        "Space" => (" ", "Space", 32, Some(" ")),
        _ => return None,
    })
}

pub async fn press_key(
    p: &Arc<Proc>,
    key: &str,
    selector: Option<&str>,
    modifiers: &[String],
    repeat: i64,
    target_id: Option<&str>,
) -> Result<Value> {
    let target = page_target(p, target_id, "page").await?;
    let tid = targets::id(&target).to_string();
    if let Some(sel) = selector {
        click(p, sel, Some(&tid), "left").await?;
    }
    let repeat = repeat.max(1);
    let single = key.encode_utf16().count() == 1;
    let (k, code, vk, text): (String, String, Option<i64>, Option<String>) = match key_map(key) {
        Some((k, c, vk, t)) => (k.into(), c.into(), Some(vk), t.map(String::from)),
        None => (
            key.into(),
            if single {
                format!("Key{}", key.to_uppercase())
            } else {
                key.into()
            },
            None,
            single.then(|| key.to_string()),
        ),
    };
    let bits = [("Alt", 1), ("Control", 2), ("Meta", 4), ("Shift", 8)]
        .iter()
        .filter(|(m, _)| modifiers.iter().any(|x| x == m))
        .fold(0, |acc, (_, b)| acc | b);
    for _ in 0..repeat {
        let down = Obj::new()
            .set("type", "keyDown")
            .set("modifiers", bits)
            .set("key", k.as_str())
            .set("code", code.as_str())
            .opt("windowsVirtualKeyCode", vk)
            .opt("text", text.clone());
        cdp(p, &tid, "Input.dispatchKeyEvent", down.build()).await?;
        let up = Obj::new()
            .set("type", "keyUp")
            .set("modifiers", bits)
            .set("key", k.as_str())
            .set("code", code.as_str())
            .opt("windowsVirtualKeyCode", vk);
        cdp(p, &tid, "Input.dispatchKeyEvent", up.build()).await?;
    }
    Ok(json!({ "targetId": tid, "key": key, "modifiers": modifiers, "repeat": repeat }))
}

#[derive(Default)]
pub struct WaitFor<'a> {
    pub selector: Option<&'a str>,
    pub hidden: Option<&'a str>,
    pub enabled: Option<&'a str>,
    pub count: Option<(&'a str, i64)>,
    pub text: Option<&'a str>,
    pub url_includes: Option<&'a str>,
    pub console_includes: Option<&'a str>,
    pub timeout_ms: Option<u64>,
    pub target_id: Option<&'a str>,
    pub screenshot_on_timeout: bool,
}

pub async fn wait_for(p: &Arc<Proc>, o: WaitFor<'_>) -> Result<Value> {
    let timeout_ms = o.timeout_ms.unwrap_or(10_000);
    let target = page_target(p, o.target_id, "page").await?;
    let tid = targets::id(&target).to_string();
    let started = Instant::now();
    let expected = [
        o.selector.is_some(),
        o.hidden.is_some(),
        o.enabled.is_some(),
        o.count.is_some(),
        o.text.is_some(),
        o.url_includes.is_some(),
        o.console_includes.is_some(),
    ]
    .iter()
    .filter(|b| **b)
    .count();
    if expected == 0 {
        bail!(
            "Provide at least one wait condition (selector, text, urlIncludes, consoleIncludes, hidden, enabled, count)"
        );
    }

    while (started.elapsed().as_millis() as u64) < timeout_ms {
        let mut matches: Vec<String> = Vec::new();
        if let Some(s) = o.selector
            && truthy(&eval_value(p, &tid, &format!("!!document.querySelector({})", q(s))).await?)
        {
            matches.push(format!("selector:{s}"));
        }
        if let Some(s) = o.hidden {
            let expr = format!(
                "(() => {{
					const el = document.querySelector({});
					if (!el) return true;
					const style = window.getComputedStyle(el);
					const hidden =
						style.display === \"none\" ||
						style.visibility === \"hidden\" ||
						style.opacity === \"0\" ||
						el.getClientRects().length === 0;
					return hidden;
				}})()",
                q(s)
            );
            if truthy(&eval_value(p, &tid, &expr).await?) {
                matches.push(format!("hidden:{s}"));
            }
        }
        if let Some(s) = o.enabled {
            let expr = format!(
                "(() => {{
					const el = document.querySelector({});
					if (!el) return false;
					const isDisabled =
						el.hasAttribute(\"disabled\") ||
						el.getAttribute(\"aria-disabled\") === \"true\" ||
						(el instanceof HTMLButtonElement && el.disabled) ||
						(el instanceof HTMLInputElement && el.disabled);
					return !isDisabled;
				}})()",
                q(s)
            );
            if truthy(&eval_value(p, &tid, &expr).await?) {
                matches.push(format!("enabled:{s}"));
            }
        }
        if let Some((s, min)) = o.count {
            let n = eval_value(
                p,
                &tid,
                &format!("document.querySelectorAll({}).length", q(s)),
            )
            .await?
            .as_i64()
            .unwrap_or(0);
            if n >= min {
                matches.push(format!("count:{s}>={min} (got {n})"));
            }
        }
        if let Some(t) = o.text {
            let expr = format!(
                "document.body && document.body.innerText.includes({})",
                q(t)
            );
            if truthy(&eval_value(p, &tid, &expr).await?) {
                matches.push(format!("text:{t}"));
            }
        }
        if let Some(u) = o.url_includes {
            let href = eval_value(p, &tid, "location.href").await?;
            if href.as_str().unwrap_or("").contains(u) {
                matches.push(format!("url:{u}"));
            }
        }
        if let Some(c) = o.console_includes
            && p.console().iter().any(|m| m.text.contains(c))
        {
            matches.push(format!("console:{c}"));
        }
        if matches.len() == expected {
            return Ok(json!({
                "targetId": tid,
                "matched": matches.join(", "),
                "elapsedMs": started.elapsed().as_millis() as u64,
            }));
        }
        sleep_ms(150).await;
    }

    let mut shot_path = None;
    if o.screenshot_on_timeout {
        let file = std::env::temp_dir().join(format!(
            "electronjs-desktop-mcp-tool-timeout-{}-{}.png",
            p.id,
            now_ms()
        ));
        match Box::pin(save_screenshot(
            p,
            &file.to_string_lossy(),
            Some(&tid),
            "png",
            None,
            None,
        ))
        .await
        {
            Ok(v) => shot_path = v["path"].as_str().map(String::from),
            Err(e) => {
                eprintln!("[electronjs-desktop-mcp-tool:warn] screenshotOnTimeout failed: {e}")
            }
        }
    }
    let d = |v: Option<&str>| v.unwrap_or("-").to_string();
    bail!(
        "wait_for timed out after {timeout_ms}ms (selector={}, hidden={}, enabled={}, count={}, text={}, urlIncludes={}, consoleIncludes={}{})",
        d(o.selector),
        d(o.hidden),
        d(o.enabled),
        o.count.map_or("-".into(), |(s, m)| format!("{s}>={m}")),
        d(o.text),
        d(o.url_includes),
        d(o.console_includes),
        shot_path
            .map(|s| format!(", screenshot={s}"))
            .unwrap_or_default()
    )
}

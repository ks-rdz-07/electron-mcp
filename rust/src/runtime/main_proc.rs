//! Main-process evaluation over the `--inspect` target: `pickMainTarget`,
//! `evaluateMain` and the helpers built on them in power-tools.ts and
//! desktop-tools.ts.

use crate::bail;
use crate::runtime::process::{self as pm, CDP_COMMAND_TIMEOUT_MS, Proc, update_targets};
use crate::runtime::targets::{self, Target, field, pick_page};
use crate::runtime::util::{Error, Obj, Result, sleep_ms, with_timeout};
use regex::Regex;
use serde_json::{Value, json};
use std::sync::{Arc, LazyLock};

pub(crate) static RE_LIKELY_MAIN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)main|electron").unwrap());

/// Resolve Electron APIs inside `Runtime.evaluate` on the `--inspect` target.
/// Bare `require` is usually missing there, so fall back to `_linkedBinding`.
pub const LOAD_ELECTRON: &str = r#"(() => {
	const req = typeof require === 'function'
		? require
		: (process.mainModule && typeof process.mainModule.require === 'function'
			? process.mainModule.require.bind(process.mainModule)
			: null);
	if (typeof req === 'function') {
		try {
			const mod = req('electron');
			if (mod && (mod.app || mod.BrowserWindow || mod.shell || mod.Menu || mod.dialog || mod.globalShortcut)) return mod;
		} catch { /* fall through */ }
	}
	const electron = {};
	try { electron.app = process._linkedBinding('electron_browser_app').app; } catch { /* */ }
	try { electron.BrowserWindow = process._linkedBinding('electron_browser_window').BrowserWindow; } catch { /* */ }
	try { electron.shell = process._linkedBinding('electron_common_shell'); } catch { /* */ }
	try { electron.dialog = process._linkedBinding('electron_browser_dialog'); } catch { /* */ }
	try { electron.Menu = req ? req('electron').Menu : null; } catch { /* */ }
	try { electron.globalShortcut = req ? req('electron').globalShortcut : null; } catch { /* */ }
	try {
		const wc = process._linkedBinding('electron_browser_web_contents');
		electron.webContents = wc;
	} catch { /* */ }
	if (!electron.app && !electron.BrowserWindow && !electron.shell && !electron.Menu) {
		throw new Error('Unable to access Electron APIs from this main-process evaluate context');
	}
	return electron;
})"#;

pub fn pick_main_target(p: &Proc, target_id: Option<&str>) -> Result<Target> {
    let ts = p.targets();
    if ts.is_empty() {
        bail!("No CDP targets available for process {}", p.id);
    }
    if target_id.is_some() {
        return pick_page(&ts, &p.id, target_id, "any").cloned();
    }
    let by_port = p.inspect_port.and_then(|ip| {
        ts.iter().find(|t| {
            targets::port(t) == Some(ip)
                || targets::ws_url(t).is_some_and(|u| u.contains(&ip.to_string()))
        })
    });
    let found = ts
        .iter()
        .find(|t| targets::ty(t) == "node")
        .or(by_port)
        .or_else(|| {
            ts.iter().find(|t| {
                targets::ty(t) == "service_worker"
                    && RE_LIKELY_MAIN.is_match(&format!(
                        "{} {}",
                        field(t, "title"),
                        field(t, "url")
                    ))
            })
        })
        .or_else(|| {
            ts.iter()
                .find(|t| targets::ty(t).to_lowercase().contains("node"))
        });
    match found {
        Some(t) => Ok(t.clone()),
        None => bail!(
            "No main/node target found for {}. Start with inspectMain:true (adds --inspect) or pass targetId from list_targets.",
            p.id
        ),
    }
}

/// `evaluateMain`: `{ targetId, targetType, result }` with the raw CDP result.
pub async fn evaluate_main(
    p: &Arc<Proc>,
    expression: &str,
    target_id: Option<&str>,
) -> Result<(String, String, Value)> {
    evaluate_main_with(p, expression, target_id, true).await
}

/// `evaluateMain` with an explicit `returnByValue`.
pub async fn evaluate_main_with(
    p: &Arc<Proc>,
    expression: &str,
    target_id: Option<&str>,
    return_by_value: bool,
) -> Result<(String, String, Value)> {
    let mut picked: Result<Target> = Err(Error::from("unreachable"));
    for attempt in 0..5 {
        let r = match update_targets(p, attempt > 0, 500).await {
            Ok(_) => pick_main_target(p, target_id),
            Err(e) => Err(e),
        };
        let done = r.is_ok() || attempt == 4 || p.inspect_port.is_none();
        picked = r;
        if done {
            break;
        }
        sleep_ms(200).await;
    }
    let t = picked?;
    let tid = targets::id(&t).to_string();
    let result = pm::cdp(
        p,
        &tid,
        "Runtime.evaluate",
        json!({ "expression": expression, "returnByValue": return_by_value, "awaitPromise": true }),
    )
    .await?;
    Ok((tid, targets::ty(&t).to_string(), result))
}

/// `evalMainOk`: the evaluated object, or its `error` when `ok` is false.
pub async fn eval_main_ok(p: &Arc<Proc>, expression: &str, label: &str) -> Result<Value> {
    let (_, _, r) = with_timeout(
        evaluate_main(p, expression, None),
        CDP_COMMAND_TIMEOUT_MS,
        label,
    )
    .await?;
    let value = &r["result"]["value"];
    if !value.is_object() || value["ok"] == false {
        match value["error"].as_str() {
            Some(e) => bail!("{e}"),
            None => bail!("{label} failed"),
        }
    }
    Ok(value.clone())
}

/// `evalInMainProcess`: the value (`{}` when absent), or the exception text.
pub async fn eval_in_main(
    p: &Arc<Proc>,
    expression: &str,
    target_id: Option<&str>,
) -> Result<Value> {
    Ok(eval_in_main_t(p, expression, target_id).await?.0)
}

/// `evalInMainProcess`: the value and the id of the target it ran on.
pub async fn eval_in_main_t(
    p: &Arc<Proc>,
    expression: &str,
    target_id: Option<&str>,
) -> Result<(Value, String)> {
    let (tid, _, r) = evaluate_main(p, expression, target_id).await?;
    if let Some(d) = r.get("exceptionDetails") {
        let msg = d["exception"]["description"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or(d["text"].as_str().filter(|s| !s.is_empty()))
            .unwrap_or("Evaluation error in main process");
        bail!("{msg}");
    }
    Ok((r["result"].get("value").cloned().unwrap_or(json!({})), tid))
}

/// Fill the `${NAME}` placeholders of a main-process script in one pass, so a
/// value that itself contains `${OTHER}` is not expanded again.
pub fn render(template: &str, vars: &[(&str, &str)]) -> String {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\$\{([A-Z][A-Z_]*)\}").unwrap());
    RE.replace_all(template, |c: &regex::Captures| {
        let name = &c[1];
        if name == "LOAD_ELECTRON" {
            return LOAD_ELECTRON.to_string();
        }
        match vars.iter().find(|(k, _)| *k == name) {
            Some((_, v)) => (*v).to_string(),
            None => c[0].to_string(),
        }
    })
    .into_owned()
}

/// `getProcessHealth`: installs the crash/hang watchdog once, then reports.
/// Runs in the main process (the `--inspect` target unless `target_id` names one).
pub async fn process_health(p: &Arc<Proc>, target_id: Option<&str>) -> Result<Value> {
    let expression = render(include_str!("js/health.js"), &[]);
    let v = eval_in_main(p, &expression, target_id).await?;
    let list = |k: &str| v[k].as_array().cloned().unwrap_or_default();
    let status = if v["crashes"].as_array().is_some_and(|a| !a.is_empty()) {
        "crashed"
    } else if list("hangs").iter().any(|h| h["state"] == "unresponsive")
        || list("windows").iter().any(|w| w["responsive"] == false)
    {
        "unresponsive"
    } else {
        "healthy"
    };
    let tail: Vec<String> = {
        let st = p.st.lock().unwrap();
        let hits: Vec<&String> = st
            .logs
            .iter()
            .filter(|l| l.contains("[stderr]") || l.contains("Error") || l.contains("crashed"))
            .collect();
        hits[hits.len().saturating_sub(10)..]
            .iter()
            .map(|s| (*s).clone())
            .collect()
    };
    let field = |k: &str| v.get(k).cloned();
    Ok(Obj::new()
        .set("status", status)
        .opt("pid", field("pid"))
        .opt("uptimeSeconds", field("uptime"))
        .opt("memory", field("memory"))
        .opt("windows", field("windows"))
        .opt("crashes", field("crashes"))
        .opt("hangs", field("hangs"))
        .set("recentStderrTail", tail)
        .build())
}

/// Only the `status` of `process_health`, which is all the composites read.
pub async fn health_status(p: &Arc<Proc>, target_id: Option<&str>) -> Result<&'static str> {
    let report = process_health(p, target_id).await?;
    Ok(match report["status"].as_str() {
        Some("crashed") => "crashed",
        Some("unresponsive") => "unresponsive",
        _ => "healthy",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_fills_placeholders_once() {
        let out = render(
            "a=${A} b=${B} js=${lower} c=${C}",
            &[("A", "${B}"), ("B", "2")],
        );
        assert_eq!(out, "a=${B} b=2 js=${lower} c=${C}");
        assert!(render("${LOAD_ELECTRON}", &[]).contains("_linkedBinding"));
    }
}

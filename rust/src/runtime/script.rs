//! `run_script`: run tool steps in order with templating, conditions,
//! expectations, retries and failure artifacts. Port of script-runner.ts.
//!
//! Differences from Node: `if` and `expect.js` predicates run in the app's
//! page (there is no JavaScript engine in this server), so with no running
//! app a condition is false and `expect.js` fails; steps can only call tools
//! this build has.

use crate::bail;
use crate::runtime::artifacts;
use crate::runtime::page::{self, truthy};
use crate::runtime::paths::validate_output_path;
use crate::runtime::process::{self as pm, Proc, cdp};
use crate::runtime::secrets::{self, Env, read_script_env};
use crate::runtime::targets;
use crate::runtime::tools::{Output, from};
use crate::runtime::util::{Obj, Result, now_ms, num, pretty, sleep_ms};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, LazyLock};

static RE_EXACT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\{\{([^{}]+)\}\}$").unwrap());
static RE_ANY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{\{([^{}]+)\}\}").unwrap());
static RE_INDEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[(\w+)\]").unwrap());

/// `getByPath`: `a.b[0].c`; `None` is `undefined`.
pub fn get_by_path(obj: &Value, path: &str) -> Option<Value> {
    let path = RE_INDEX.replace_all(path, ".$1");
    let mut cur = obj.clone();
    if cur.is_null() {
        return None;
    }
    for part in path.split('.').filter(|p| !p.is_empty()) {
        if cur.is_null() || matches!(part, "__proto__" | "constructor" | "prototype") {
            return None;
        }
        cur = match &cur {
            Value::Object(m) => m.get(part).cloned()?,
            Value::Array(a) if part == "length" => json!(a.len()),
            Value::Array(a) => part.parse::<usize>().ok().and_then(|i| a.get(i).cloned())?,
            Value::String(s) if part == "length" => json!(s.encode_utf16().count()),
            _ => return None,
        };
    }
    Some(cur)
}

/// `String(v ?? "")`.
fn js_to_string(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.as_f64().map_or(n.to_string(), |f| num(f).to_string()),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Array(a)) => a
            .iter()
            .map(|x| js_to_string(Some(x)))
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".into(),
    }
}

pub struct Ctx<'a> {
    pub vars: &'a Map<String, Value>,
    pub steps: &'a [Value],
    pub env: Env<'a>,
}

/// `interpolateVariables`; `None` is `undefined` (dropped from objects).
pub fn interpolate(v: &Value, ctx: &Ctx, on_secret: &mut dyn FnMut(&str)) -> Result<Option<Value>> {
    let vars = Value::Object(ctx.vars.clone());
    let steps = Value::Array(ctx.steps.to_vec());
    Ok(Some(match v {
        Value::String(s) => {
            if let Some(c) = RE_EXACT.captures(s) {
                let expr = c[1].trim();
                if let Some(name) = expr.strip_prefix("secret:") {
                    let secret = read_script_env(name, ctx.env)?;
                    if let Some(s) = &secret {
                        on_secret(s);
                    }
                    return Ok(secret.map(Value::from));
                }
                if let Some(path) = expr.strip_prefix("vars.") {
                    return Ok(get_by_path(&vars, path));
                }
                if expr.starts_with("steps[") {
                    return Ok(get_by_path(&steps, &expr[5..]));
                }
                if let Some(name) = expr.strip_prefix("env.") {
                    return Ok(read_script_env(name, ctx.env)?.map(Value::from));
                }
            }
            let mut err = None;
            let out = RE_ANY.replace_all(s, |c: &regex::Captures| {
                let expr = c[1].trim();
                let r: Result<String> = (|| {
                    if let Some(name) = expr.strip_prefix("secret:") {
                        let s = read_script_env(name, ctx.env)?.unwrap_or_default();
                        if !s.is_empty() {
                            on_secret(&s);
                        }
                        return Ok(s);
                    }
                    if let Some(path) = expr.strip_prefix("vars.") {
                        return Ok(js_to_string(get_by_path(&vars, path).as_ref()));
                    }
                    if expr.starts_with("steps[") {
                        return Ok(js_to_string(get_by_path(&steps, &expr[5..]).as_ref()));
                    }
                    if let Some(name) = expr.strip_prefix("env.") {
                        return Ok(read_script_env(name, ctx.env)?.unwrap_or_default());
                    }
                    Ok(String::new())
                })();
                r.unwrap_or_else(|e| {
                    err.get_or_insert(e);
                    String::new()
                })
            });
            if let Some(e) = err {
                return Err(e);
            }
            Value::String(out.into_owned())
        }
        Value::Array(a) => Value::Array(
            a.iter()
                .map(|x| Ok(interpolate(x, ctx, on_secret)?.unwrap_or(Value::Null)))
                .collect::<Result<_>>()?,
        ),
        Value::Object(o) => {
            let mut m = Map::new();
            for (k, x) in o {
                if let Some(x) = interpolate(x, ctx, on_secret)? {
                    m.insert(k.clone(), x);
                }
            }
            Value::Object(m)
        }
        other => other.clone(),
    }))
}

/// Evaluate an agent-supplied predicate in the app page. `Err` carries the
/// thrown message.
async fn page_predicate(p: Option<&Arc<Proc>>, expression: String) -> Result<bool> {
    let Some(p) = p.filter(|p| p.status() == "running") else {
        bail!("no running app to evaluate the expression in");
    };
    let t = page::page_target(p, None, "page").await?;
    let tid = targets::id(&t).to_string();
    let r = cdp(
        p,
        &tid,
        "Runtime.evaluate",
        json!({ "expression": expression, "returnByValue": true, "awaitPromise": true }),
    )
    .await?;
    if let Some(d) = r.get("exceptionDetails") {
        let desc = d["exception"]["description"]
            .as_str()
            .or(d["text"].as_str())
            .unwrap_or("evaluate error");
        let first = desc.lines().next().unwrap_or("");
        // "ReferenceError: x is not defined" -> "x is not defined", like err.message.
        let msg = match first.split_once(": ") {
            Some((kind, rest)) if kind.ends_with("Error") && !kind.contains(' ') => rest,
            _ => first,
        };
        bail!("{msg}");
    }
    Ok(truthy(&r["result"]["value"]))
}

async fn evaluate_condition(
    condition: &str,
    ctx: &Ctx<'_>,
    p: Option<&Arc<Proc>>,
    secrets: &[String],
) -> bool {
    let mut resolved = condition.trim().to_string();
    match resolved.as_str() {
        "true" => return true,
        "false" => return false,
        _ => {}
    }
    if resolved.contains("{{") {
        match interpolate(&Value::String(resolved.clone()), ctx, &mut |_| {}) {
            Err(_) => return false,
            Ok(Some(Value::Bool(b))) => return b,
            Ok(Some(Value::String(s))) => {
                resolved = s.trim().to_string();
                match resolved.as_str() {
                    "true" => return true,
                    "false" => return false,
                    _ => {}
                }
            }
            Ok(other) => return other.as_ref().is_some_and(truthy),
        }
    }
    let data = |v: Value| secrets::redact_deep(&v, secrets);
    let expr = format!(
        "((vars, steps) => Boolean({resolved}))({}, {})",
        data(Value::Object(ctx.vars.clone())),
        data(Value::Array(ctx.steps.to_vec()))
    );
    page_predicate(p, expr).await.unwrap_or(false)
}

/// JavaScript `===` on JSON values: objects and arrays are never equal.
fn strict_eq(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(Value::Number(x)), Some(Value::Number(y))) => x.as_f64() == y.as_f64(),
        (Some(x @ (Value::Null | Value::Bool(_) | Value::String(_))), Some(y)) => x == y,
        _ => false,
    }
}

fn stringify(v: Option<&Value>) -> String {
    v.map_or("undefined".into(), Value::to_string)
}

async fn evaluate_expectation(
    expect: &Value,
    output: &Value,
    is_error: bool,
    p: Option<&Arc<Proc>>,
    secrets: &[String],
) -> std::result::Result<(), String> {
    if let Some(status) = expect["status"].as_str()
        && is_error != (status == "error")
    {
        return Err(format!(
            "Expected status \"{status}\", but step finished with {}",
            if is_error { "error" } else { "success" }
        ));
    }
    if let Some(want) = expect["contains"].as_str().filter(|s| !s.is_empty()) {
        let s = match output {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        if !s.contains(want) {
            return Err(format!(
                "Output does not contain expected substring \"{want}\""
            ));
        }
    }
    if let Some(eq) = expect.get("equals").filter(|e| e.is_object()) {
        let path = eq["path"].as_str().unwrap_or("");
        let actual = get_by_path(output, path);
        if !strict_eq(actual.as_ref(), eq.get("value")) {
            return Err(format!(
                "Expected path \"{path}\" to equal {}, got {}",
                stringify(eq.get("value")),
                stringify(actual.as_ref())
            ));
        }
    }
    if let Some(js) = expect["js"].as_str().filter(|s| !s.is_empty()) {
        let data = secrets::redact_deep(output, secrets);
        match page_predicate(p, format!("((result) => Boolean({js}))({data})")).await {
            Ok(true) => {}
            Ok(false) => return Err(format!("JavaScript expectation expression failed: {js}")),
            Err(e) => {
                return Err(format!(
                    "Error evaluating expectation JS ({js}): {}",
                    e.message
                ));
            }
        }
    }
    Ok(())
}

fn q(v: &Value) -> String {
    v.to_string()
}

/// `args.k || ""`.
fn or_empty(args: &Value, k: &str) -> Value {
    match args.get(k) {
        Some(v) if truthy(v) => v.clone(),
        _ => json!(""),
    }
}

pub fn generate_playwright(steps: &[Value], app_path: &str) -> String {
    let mut lines: Vec<String> = vec![
        r#"import { test, expect, _electron as electron } from "@playwright/test";"#.into(),
        String::new(),
        r#"test("automated electron workflow generated by electronjs-desktop-mcp-tool", async () => {"#.into(),
        "  const electronApp = await electron.launch({".into(),
        format!("    args: [{}],", q(&json!(app_path))),
        "  });".into(),
        "  const page = await electronApp.firstWindow();".into(),
        String::new(),
    ];
    for (i, s) in steps.iter().enumerate() {
        let empty = json!({});
        let args = s.get("args").filter(|a| truthy(a)).unwrap_or(&empty);
        let tool = s["tool"].as_str().unwrap_or("");
        let label = match s["name"].as_str().filter(|n| !n.is_empty()) {
            Some(n) => format!("// [{}] {n}", i + 1),
            None => format!("// [{}] {}", i + 1, js_to_string(s.get("tool"))),
        };
        lines.push(format!("  {label}"));
        let a = |k: &str| q(&or_empty(args, k));
        let set = |k: &str| args.get(k).is_some_and(truthy);
        match tool {
            "navigate" => lines.push(format!("  await page.goto({});", a("url"))),
            "click" => lines.push(format!("  await page.locator({}).click();", a("selector"))),
            "click_ax" => lines.push(if set("role") {
                format!(
                    "  await page.getByRole({}, {{ name: {} }}).click();",
                    q(&args["role"]),
                    a("name")
                )
            } else {
                format!(
                    "  await page.getByRole(\"button\", {{ name: {} }}).click();",
                    a("name")
                )
            }),
            "type_text" => {
                let method = if set("clear") {
                    "fill"
                } else {
                    "pressSequentially"
                };
                lines.push(format!(
                    "  await page.locator({}).{method}({});",
                    a("selector"),
                    a("text")
                ));
                if set("pressEnter") {
                    lines.push("  await page.keyboard.press(\"Enter\");".into());
                }
            }
            "type_ax" => lines.push(format!(
                "  await page.getByRole(\"textbox\", {{ name: {} }}).fill({});",
                a("name"),
                a("text")
            )),
            "press_key" => lines.push(format!("  await page.keyboard.press({});", a("key"))),
            "hover" => lines.push(format!("  await page.locator({}).hover();", a("selector"))),
            "select_option" => {
                let v = if set("value") { a("value") } else { a("label") };
                lines.push(format!(
                    "  await page.locator({}).selectOption({v});",
                    a("selector")
                ));
            }
            "wait_for" => lines.push(if set("selector") {
                format!(
                    "  await page.locator({}).waitFor({{ state: \"visible\" }});",
                    q(&args["selector"])
                )
            } else {
                "  await page.waitForTimeout(1000);".into()
            }),
            "assert_ui" => {
                if set("selector") {
                    lines.push(format!(
                        "  await expect(page.locator({})).toBeVisible();",
                        q(&args["selector"])
                    ));
                }
                if set("textIncludes") {
                    lines.push(format!(
                        "  await expect(page.locator(\"body\")).toContainText({});",
                        q(&args["textIncludes"])
                    ));
                }
                if set("titleIncludes") {
                    lines.push(format!(
                        "  await expect(page).toHaveTitle(new RegExp({}));",
                        q(&args["titleIncludes"])
                    ));
                }
                if set("urlIncludes") {
                    lines.push(format!(
                        "  await expect(page).toHaveURL(new RegExp({}));",
                        q(&args["urlIncludes"])
                    ));
                }
            }
            "save_screenshot" => {
                let path = if set("path") {
                    args["path"].clone()
                } else {
                    json!("screenshot.png")
                };
                lines.push(format!(
                    "  await page.screenshot({{ path: {} }});",
                    q(&path)
                ));
            }
            "evaluate" => lines.push(format!("  await page.evaluate({});", a("expression"))),
            "evaluate_main" => lines.push(format!(
                "  await electronApp.evaluate(async () => {{ {} }});",
                js_to_string(Some(&or_empty(args, "expression")))
            )),
            _ => lines.push(format!(
                "  // MCP tool \"{}\" without direct Playwright translation",
                js_to_string(s.get("tool"))
            )),
        }
        lines.push(String::new());
    }
    lines.push("  await electronApp.close();".into());
    lines.push("});".into());
    lines.join("\n")
}

type ToolFuture<'a> = Pin<Box<dyn Future<Output = Option<Output>> + Send + 'a>>;

/// Call another tool the way the Node runner calls a registered handler:
/// without schema validation for runtime tools. Boxed with an explicit type
/// because run_script is itself a tool (async recursion).
fn call_tool<'a>(name: &'a str, args: &'a Map<String, Value>) -> ToolFuture<'a> {
    Box::pin(async move {
        if let Some(out) = crate::runtime::tools::call(name, args).await {
            return Some(out);
        }
        match crate::knowledge::call(name, Some(args)) {
            Err(e) if e.ends_with(" not found") => None,
            Ok(text) => Some(Output {
                image: None,
                text,
                is_error: false,
            }),
            Err(text) => Some(Output {
                image: None,
                text,
                is_error: true,
            }),
        }
    })
}

fn load_steps(script: &Value) -> Result<(Vec<Value>, bool)> {
    let parse = |text: &str| -> Result<Vec<Value>> {
        let v: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        Ok(match v {
            Value::Array(a) => a,
            other => other["steps"].as_array().cloned().unwrap_or_default(),
        })
    };
    match script {
        Value::String(s) => {
            let t = s.trim();
            if t.starts_with('[') || t.starts_with('{') {
                return Ok((parse(t)?, true));
            }
            let path = validate_output_path(t)?;
            if !path.exists() {
                bail!("Invalid script: expected JSON array or existing file path, got \"{t}\"");
            }
            let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
            Ok((parse(&text)?, true))
        }
        Value::Array(a) => Ok((a.clone(), false)),
        _ => bail!("Invalid script: steps array required"),
    }
}

fn failed_network(e: &Value) -> bool {
    truthy(&e["failed"]) || e["status"].as_f64().is_some_and(|s| s >= 400.0)
}

fn tail<T: Clone>(v: Vec<T>, n: usize) -> Vec<T> {
    v[v.len().saturating_sub(n)..].to_vec()
}

fn step_base(i: usize, step: &Value, tool: &str, args: Value, status: &str, ms: u64) -> Obj {
    Obj::new()
        .set("index", i)
        .opt("name", step.get("name").cloned())
        .set("tool", tool)
        .set("args", args)
        .set("status", status)
        .set("durationMs", ms)
}

pub async fn run(args: &Map<String, Value>) -> Result<Value> {
    let (steps, _) = load_steps(args.get("script").unwrap_or(&Value::Null))?;
    let process_id = args.get("processId").and_then(Value::as_str);
    let mut vars = args
        .get("variables")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut timeline: Vec<Value> = Vec::new();
    let started = now_ms();
    let (mut passed, mut failed, mut skipped) = (0usize, 0usize, 0usize);
    let mut success = true;
    let stop_on_error = args.get("stopOnFirstError") != Some(&Value::Bool(false));
    let capture = args.get("captureFailureArtifacts") != Some(&Value::Bool(false));
    let mut proc = pm::resolve(process_id).ok();
    // Every secret this run resolved, masked in the report.
    let mut seen: Vec<String> = Vec::new();
    let env = &secrets::process_env;

    for (i, step) in steps.iter().enumerate() {
        let step_start = now_ms();
        let tool = step["tool"].as_str().unwrap_or("").to_string();
        if let Some(cond) = step
            .get("if")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
        {
            let ctx = Ctx {
                vars: &vars,
                steps: &timeline,
                env,
            };
            if !Box::pin(evaluate_condition(cond, &ctx, proc.as_ref(), &seen)).await {
                let raw = step
                    .get("args")
                    .filter(|a| truthy(a))
                    .cloned()
                    .unwrap_or(json!({}));
                timeline.push(step_base(i, step, &tool, raw, "skipped", 0).build());
                skipped += 1;
                continue;
            }
        }
        let ms = |k: &str| step.get(k).and_then(Value::as_f64).filter(|v| *v > 0.0);
        if let Some(d) = ms("delayBeforeMs") {
            sleep_ms(d as u64).await;
        }
        let mut raw = step
            .get("args")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if let Some(id) = process_id
            && !raw.contains_key("processId")
        {
            raw.insert("processId".into(), id.into());
        }
        let ctx = Ctx {
            vars: &vars,
            steps: &timeline,
            env,
        };
        let call_args = interpolate(&Value::Object(raw), &ctx, &mut |s| {
            if let Some(p) = &proc {
                p.add_secret(s);
            }
            if !seen.iter().any(|x| x == s) {
                seen.push(s.to_string());
            }
        })?
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();

        let max_attempts = step["retry"]["maxAttempts"]
            .as_f64()
            .filter(|n| *n != 0.0)
            .map_or(1.0, |n| n.max(1.0)) as u32;
        let delay = step["retry"]["delayMs"].as_f64().unwrap_or(500.0);
        let backoff = step["retry"]["backoff"].as_f64().unwrap_or(1.0);
        let (mut last_error, mut last_result, mut ok) = (None::<String>, None::<Value>, false);
        let mut registered = true;
        for attempt in 1..=max_attempts {
            let Some(out) = call_tool(&tool, &call_args).await else {
                registered = false;
                break;
            };
            let parsed =
                serde_json::from_str::<Value>(&out.text).unwrap_or(Value::String(out.text.clone()));
            last_result = Some(parsed.clone());
            if out.is_error {
                last_error = Some(match &parsed {
                    Value::String(s) => s.clone(),
                    _ => out.text.clone(),
                });
            } else if let Some(expect) = step.get("expect").filter(|e| e.is_object()) {
                match Box::pin(evaluate_expectation(
                    expect,
                    &parsed,
                    false,
                    proc.as_ref(),
                    &seen,
                ))
                .await
                {
                    Ok(()) => {
                        ok = true;
                        break;
                    }
                    Err(e) => last_error = Some(e),
                }
            } else {
                ok = true;
                break;
            }
            if attempt < max_attempts {
                sleep_ms((delay * backoff.powi(attempt as i32 - 1)) as u64).await;
            }
        }
        let args_v = Value::Object(call_args);
        if !registered {
            timeline.push(
                step_base(i, step, &tool, args_v, "failed", now_ms() - step_start)
                    .set(
                        "error",
                        format!("Tool \"{tool}\" is not registered on this MCP server"),
                    )
                    .build(),
            );
            failed += 1;
            success = false;
            if stop_on_error {
                break;
            }
            continue;
        }
        let duration = now_ms() - step_start;
        if ok {
            passed += 1;
            if let Some(name) = step["assign"].as_str().filter(|n| !n.is_empty()) {
                vars.insert(name.into(), last_result.clone().unwrap_or(Value::Null));
            }
            timeline.push(
                step_base(i, step, &tool, args_v, "passed", duration)
                    .opt("result", last_result)
                    .build(),
            );
        } else {
            failed += 1;
            success = false;
            if proc.is_none() {
                proc = pm::resolve(process_id).ok();
            }
            let mut shot = None;
            let mut diag = None;
            if let Some(p) = proc.as_ref().filter(|_| capture) {
                let out =
                    std::env::temp_dir().join(format!("script-failure-step-{i}-{}.png", now_ms()));
                if let Ok(saved) = Box::pin(page::save_screenshot(
                    p,
                    &out.to_string_lossy(),
                    None,
                    "png",
                    None,
                    None,
                ))
                .await
                {
                    let path = saved["path"].as_str().unwrap_or("").to_string();
                    shot = Some(artifacts::register(
                        &p.id,
                        "screenshot",
                        std::path::Path::new(&path),
                        None,
                    ));
                }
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
                    .filter(|e| failed_network(e))
                    .cloned()
                    .collect();
                diag = Some(
                    json!({ "consoleErrors": tail(errors, 5), "networkFailures": tail(failures, 5) }),
                );
            }
            timeline.push(
                step_base(i, step, &tool, args_v, "failed", duration)
                    .opt("error", last_error)
                    .opt("result", last_result)
                    .opt("failureScreenshotUri", shot)
                    .opt("diagnostics", diag)
                    .build(),
            );
            if step["onError"] != "continue" && stop_on_error {
                break;
            }
        }
        if let Some(d) = ms("delayAfterMs") {
            sleep_ms(d as u64).await;
        }
    }

    let (mut code, mut exported_path) = (None::<String>, None::<String>);
    let write = |path: &str, text: &str| -> Result<String> {
        let p = validate_output_path(path)?;
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(&p, text).map_err(|e| e.to_string())?;
        Ok(p.display().to_string())
    };
    let export_path = args
        .get("exportPath")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    match args.get("exportAs").and_then(Value::as_str) {
        Some("playwright") => {
            let app = proc
                .as_ref()
                .map_or(".".to_string(), |p| p.app_path.clone());
            let c = generate_playwright(&steps, if app.is_empty() { "." } else { &app });
            if let Some(path) = export_path {
                exported_path = Some(write(path, &c)?);
            }
            code = Some(c);
        }
        Some("json") => {
            let recipe = pretty(&json!({ "steps": steps, "variables": vars }));
            match export_path {
                Some(path) => exported_path = Some(write(path, &recipe)?),
                None => code = Some(recipe),
            }
        }
        _ => {}
    }
    let report = Obj::new()
        .set("success", success)
        .set("totalSteps", steps.len())
        .set("passedSteps", passed)
        .set("failedSteps", failed)
        .set("skippedSteps", skipped)
        .set("durationMs", now_ms() - started)
        .set("vars", vars)
        .set("timeline", timeline)
        .opt("exportedCode", code.filter(|c| !c.is_empty()))
        .opt("exportedPath", exported_path)
        .build();
    // Resolved secrets end up in step args and vars: mask them in the report.
    Ok(secrets::redact_deep(&report, &seen))
}

pub async fn run_tool(args: &Map<String, Value>) -> Output {
    from(Box::pin(run(args)).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(name: &str) -> Option<String> {
        match name {
            "ELECTRON_MCP_T_TOKEN" => Some("tok".into()),
            "HOME_SECRET" => Some("leak".into()),
            _ => None,
        }
    }

    #[test]
    fn paths_follow_javascript() {
        let v = json!({ "a": [{ "b": 2 }], "s": "héllo" });
        assert_eq!(get_by_path(&v, "a[0].b"), Some(json!(2)));
        assert_eq!(get_by_path(&v, "a.length"), Some(json!(1)));
        assert_eq!(get_by_path(&v, "s.length"), Some(json!(5)));
        assert_eq!(get_by_path(&v, "a.__proto__"), None);
        assert_eq!(get_by_path(&v, "x.y"), None);
    }

    #[test]
    fn interpolation_exact_and_embedded() {
        let vars: Map<String, Value> =
            serde_json::from_str(r#"{"n":3,"o":{"k":"v"},"l":[1,null,"x"]}"#).unwrap();
        let steps = vec![json!({ "result": { "id": "p1" } })];
        let ctx = Ctx {
            vars: &vars,
            steps: &steps,
            env: &env,
        };
        let mut seen = Vec::new();
        let args = json!({
            "n": "{{vars.n}}", "gone": "{{vars.missing}}", "id": "{{ steps[0].result.id }}",
            "s": "n={{vars.n}} o={{vars.o}} l={{vars.l}} t={{secret:ELECTRON_MCP_T_TOKEN}} u={{other}}",
            "arr": ["{{vars.missing}}"],
        });
        let out = interpolate(&args, &ctx, &mut |s| seen.push(s.to_string()))
            .unwrap()
            .unwrap();
        assert_eq!(
            out,
            json!({ "n": 3, "id": "p1", "s": "n=3 o=[object Object] l=1,,x t=tok u=", "arr": [null] })
        );
        assert_eq!(seen, ["tok"]);
        let e = interpolate(&json!("{{env.HOME_SECRET}}"), &ctx, &mut |_| {}).unwrap_err();
        assert!(e.message.contains("ELECTRON_MCP_"), "{e}");
        let e = interpolate(&json!("x {{secret:HOME_SECRET}}"), &ctx, &mut |_| {}).unwrap_err();
        assert!(e.message.contains("ELECTRON_MCP_"), "{e}");
    }

    #[test]
    fn strict_equality_matches_javascript() {
        assert!(strict_eq(Some(&json!(1)), Some(&json!(1.0))));
        assert!(strict_eq(None, None));
        assert!(!strict_eq(Some(&json!({})), Some(&json!({}))));
        assert!(!strict_eq(Some(&json!(null)), None));
        assert_eq!(stringify(None), "undefined");
    }

    #[test]
    fn playwright_export() {
        let steps = vec![
            json!({ "tool": "click", "args": { "selector": "#go" } }),
            json!({ "name": "fill", "tool": "type_text", "args": { "selector": "#name", "text": "hi", "clear": true, "pressEnter": true } }),
            json!({ "tool": "zzz" }),
        ];
        let code = generate_playwright(&steps, ".");
        assert!(code.contains("  // [1] click\n  await page.locator(\"#go\").click();"));
        assert!(code.contains("  // [2] fill\n  await page.locator(\"#name\").fill(\"hi\");\n  await page.keyboard.press(\"Enter\");"));
        assert!(code.contains("// MCP tool \"zzz\" without direct Playwright translation"));
        assert!(code.ends_with("  await electronApp.close();\n});"));
    }

    #[tokio::test]
    async fn script_reports_mask_resolved_secrets() {
        // SAFETY: test-only variable with a unique name.
        unsafe { std::env::set_var("ELECTRON_MCP_T_SCRIPT_PW", "pw-123") };
        let args: Map<String, Value> = serde_json::from_value(json!({
            "script": [{ "tool": "electron_explain_concept", "args": { "concept": "{{secret:ELECTRON_MCP_T_SCRIPT_PW}}" }, "assign": "x" }],
            "variables": { "copy": "{{secret:ELECTRON_MCP_T_SCRIPT_PW}}" },
        }))
        .unwrap();
        let report = Box::pin(run(&args)).await.unwrap();
        let text = report.to_string();
        assert!(!text.contains("pw-123"), "{text}");
        assert!(text.contains("[REDACTED]"), "{text}");
        assert_eq!(report["totalSteps"], 1);
    }

    #[tokio::test]
    async fn unknown_tools_and_conditions() {
        let args: Map<String, Value> = serde_json::from_value(json!({
            "script": [
                { "tool": "electron_knowledge_version", "if": "false" },
                { "tool": "electron_knowledge_version", "expect": { "contains": "Electron" } },
                { "tool": "no_such_tool" },
                { "tool": "electron_knowledge_version" },
            ],
            "exportAs": "json",
        }))
        .unwrap();
        let r = Box::pin(run(&args)).await.unwrap();
        assert_eq!(
            (
                r["skippedSteps"].clone(),
                r["passedSteps"].clone(),
                r["failedSteps"].clone()
            ),
            (json!(1), json!(1), json!(1))
        );
        assert_eq!(
            r["timeline"][2]["error"],
            "Tool \"no_such_tool\" is not registered on this MCP server"
        );
        assert_eq!(
            r["timeline"].as_array().unwrap().len(),
            3,
            "stops on first error"
        );
        assert!(
            r["exportedCode"]
                .as_str()
                .unwrap()
                .starts_with("{\n  \"steps\"")
        );
    }
}

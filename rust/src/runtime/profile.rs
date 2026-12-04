//! Profiling and debugging tools: tracing, CPU profiles, heap snapshots,
//! coverage, screencasts, breakpoints, stack resolution, emulation, PDF and
//! MHTML capture, and the perf/leak composites. Port of tools/profile.ts and
//! the matching functions in power-tools.ts and process-manager.ts.

use crate::bail;
use crate::runtime::actions::eval_page;
use crate::runtime::main_proc::{self, LOAD_ELECTRON};
use crate::runtime::network::{with_artifact, write_output};
use crate::runtime::page::{self, page_target, truthy};
use crate::runtime::page_tools::with_proc;
use crate::runtime::paths::validate_output_path;
use crate::runtime::process::{
    self as pm, CDP_COMMAND_TIMEOUT_MS, Proc, cdp, connect_target, ensure_monitoring, execute,
};
use crate::runtime::targets;
use crate::runtime::tools::{A, Output};
use crate::runtime::util::{Error, Obj, Result, now_ms, num, pretty, sleep_ms, with_timeout};
use base64::Engine;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

const HEAP_TIMEOUT_MS: u64 = 60_000;

async fn tid(p: &Arc<Proc>, target_id: Option<&str>) -> Result<String> {
    Ok(targets::id(&page_target(p, target_id, "page").await?).to_string())
}

pub(crate) async fn call(name: &str, a: &A<'_>, pid: Option<&str>) -> Option<Output> {
    let target = a.s("targetId");
    let path = a.s("path");
    Some(match name {
        "start_tracing" => {
            with_proc(pid, |p| async move {
                start_tracing(&p, a.s("categories"), target).await
            })
            .await
        }
        "stop_tracing" => {
            with_proc(pid, |p| async move {
                let r = stop_tracing(&p, path).await?;
                Ok(with_artifact(&p, "trace", r))
            })
            .await
        }
        "get_performance_metrics" => {
            with_proc(pid, |p| async move {
                let r = metrics(&p, target).await?;
                Ok(Obj::new()
                    .set("processId", p.id.as_str())
                    .extend(&r)
                    .build())
            })
            .await
        }
        "start_cpu_profile" => with_proc(pid, |p| async move { start_cpu(&p, target).await }).await,
        "stop_cpu_profile" => {
            with_proc(pid, |p| async move {
                let r = stop_cpu(&p, path).await?;
                Ok(with_artifact(&p, "cpuprofile", r))
            })
            .await
        }
        "heap_snapshot" => {
            with_proc(pid, |p| async move {
                let r = heap_snapshot(&p, path, target).await?;
                Ok(with_artifact(&p, "heapsnapshot", r))
            })
            .await
        }
        "diff_screenshot" => {
            with_proc(pid, |p| async move {
                diff_screenshot(
                    &p,
                    a.s("baselinePath").unwrap_or(""),
                    a.s("currentPath"),
                    a.s("selector"),
                    target,
                )
                .await
            })
            .await
        }
        "get_audit_issues" => {
            with_proc(pid, |p| async move {
                let issues = p.st.lock().unwrap().audits.clone();
                let issues = match a.i("tail") {
                    Some(t) => issues[issues.len().saturating_sub(t.max(0) as usize)..].to_vec(),
                    None => issues,
                };
                Ok(json!({ "processId": p.id, "issues": issues }))
            })
            .await
        }
        "start_coverage" => {
            with_proc(pid, |p| async move {
                start_coverage(&p, a.b("css").unwrap_or(false), target).await
            })
            .await
        }
        "stop_coverage" => with_proc(pid, |p| async move { stop_coverage(&p, path).await }).await,
        "set_file_input" => {
            with_proc(pid, |p| async move {
                set_file_input(
                    &p,
                    a.s("selector").unwrap_or(""),
                    &a.strings("files"),
                    target,
                )
                .await
            })
            .await
        }
        "emulate" => with_proc(pid, |p| async move { emulate(&p, a, target).await }).await,
        "start_screencast" => {
            with_proc(pid, |p| async move {
                start_screencast(
                    &p,
                    a.i("maxFrames"),
                    a.i("everyNthFrame"),
                    a.s("format"),
                    a.i("quality"),
                    target,
                )
                .await
            })
            .await
        }
        "stop_screencast" => {
            let r = Box::pin(async {
                let p = pm::require_running(pid)?;
                let (rest, last) = stop_screencast(&p, path).await?;
                if path.is_some()
                    && let Some(saved) = rest["path"].as_str()
                {
                    crate::runtime::artifacts::register(
                        &p.id,
                        "screenshot",
                        Path::new(saved),
                        None,
                    );
                }
                Ok::<_, Error>((rest, last))
            })
            .await;
            match r {
                Err(e) => Output::err(e.message),
                Ok((rest, Some(data))) if path.is_none() => Output {
                    text: pretty(
                        &Obj::new()
                            .extend(&rest)
                            .set("lastFrameBase64", "[see image]")
                            .build(),
                    ),
                    image: Some((data, "image/png".into())),
                    is_error: false,
                },
                Ok((rest, _)) => Output::ok(rest),
            }
        }
        "set_breakpoint" => {
            with_proc(pid, |p| async move {
                set_breakpoint(
                    &p,
                    a.0.get("lineNumber").cloned().unwrap_or(json!(0)),
                    a.s("url"),
                    a.s("urlRegex"),
                    a.0.get("columnNumber").cloned(),
                    target,
                )
                .await
            })
            .await
        }
        "remove_breakpoint" => {
            with_proc(pid, |p| async move {
                remove_breakpoint(&p, a.s("breakpointId").unwrap_or(""), target).await
            })
            .await
        }
        "resolve_stack" => {
            with_proc(pid, |p| async move {
                let frames =
                    a.0.get("frames")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                resolve_stack(&p, &frames, a.i("contextLines"), target).await
            })
            .await
        }
        "perf_audit" => {
            with_proc(pid, |p| async move {
                perf_audit(
                    &p,
                    target,
                    a.b("includeAudits") != Some(false),
                    a.b("includeNavTiming") != Some(false),
                )
                .await
            })
            .await
        }
        "capture_mhtml" => {
            with_proc(pid, |p| async move {
                let r = capture_mhtml(&p, path, target).await?;
                Ok(with_artifact(&p, "mhtml", r))
            })
            .await
        }
        "virtual_clock" => {
            with_proc(pid, |p| async move {
                virtual_clock(
                    &p,
                    a.s("policy").unwrap_or("pause"),
                    a.0.get("budget").and_then(Value::as_f64),
                    target,
                )
                .await
            })
            .await
        }
        "print_pdf" => {
            with_proc(pid, |p| async move {
                let r = print_pdf(
                    &p,
                    path,
                    a.b("landscape").unwrap_or(false),
                    a.b("printBackground") != Some(false),
                    target,
                )
                .await?;
                Ok(with_artifact(&p, "pdf", r))
            })
            .await
        }
        "perf_snapshot" => {
            with_proc(pid, |p| async move {
                perf_snapshot(
                    &p,
                    a.i("durationMs"),
                    a.b("reload").unwrap_or(false),
                    target,
                )
                .await
            })
            .await
        }
        "leak_check" => {
            with_proc(pid, |p| async move {
                let mut r = leak_check(
                    &p,
                    a.i("iterations"),
                    a.s("actionScript"),
                    target,
                    a.b("captureSnapshots").unwrap_or(false),
                )
                .await?;
                for k in ["baselineSnapshotUri", "finalSnapshotUri"] {
                    if let Some(path) = r[k].as_str().map(String::from) {
                        let uri = crate::runtime::artifacts::register(
                            &p.id,
                            "heapsnapshot",
                            Path::new(&path),
                            None,
                        );
                        r[k] = json!(uri);
                    }
                }
                Ok(r)
            })
            .await
        }
        _ => return None,
    })
}

fn bytes_len(s: &str) -> usize {
    s.len()
}

// ---------------------------------------------------------------------------
// Tracing

const DEFAULT_TRACE_CATEGORIES: &str = "devtools.timeline,v8.execute,disabled-by-default-devtools.timeline,disabled-by-default-devtools.timeline.frame,disabled-by-default-devtools.timeline.stack,disabled-by-default-v8.cpu_profiler,disabled-by-default-v8.cpu_profiler.hires";

struct Trace {
    target_id: String,
    categories: String,
    started_at: u64,
    events: Arc<Mutex<Vec<Value>>>,
    /// Ends when `Tracing.tracingComplete` arrives (or the connection closes).
    collector: tokio::task::JoinHandle<()>,
    client: Arc<crate::runtime::cdp::Cdp>,
}

// shortcut: sessions of a stopped app are not cleaned up (Node's registerProcessCleanup); process ids are never reused, so this only holds memory
static TRACES: LazyLock<Mutex<HashMap<String, Trace>>> = LazyLock::new(Mutex::default);

pub async fn start_tracing(
    p: &Arc<Proc>,
    categories: Option<&str>,
    target_id: Option<&str>,
) -> Result<Value> {
    let tid = tid(p, target_id).await?;
    if TRACES.lock().unwrap().contains_key(&p.id) {
        bail!(
            "Tracing already active for {}. Call stop_tracing first.",
            p.id
        );
    }
    let client = connect_target(p, &tid).await?;
    let categories = categories
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .unwrap_or(DEFAULT_TRACE_CATEGORIES)
        .to_string();
    let events: Arc<Mutex<Vec<Value>>> = Arc::default();
    let mut rx = client.listen();
    let sink = events.clone();
    let collector = tokio::spawn(async move {
        while let Some((method, params)) = rx.recv().await {
            match method.as_str() {
                "Tracing.dataCollected" => {
                    if let Some(v) = params["value"].as_array() {
                        sink.lock().unwrap().extend(v.iter().cloned());
                    }
                }
                "Tracing.tracingComplete" => return,
                _ => {}
            }
        }
    });
    let started = client
        .send(
            "Tracing.start",
            json!({ "categories": categories, "transferMode": "ReportEvents", "options": "record-as-much-as-possible" }),
        )
        .await;
    if let Err(e) = started {
        collector.abort();
        return Err(e);
    }
    TRACES.lock().unwrap().insert(
        p.id.clone(),
        Trace {
            target_id: tid.clone(),
            categories: categories.clone(),
            started_at: now_ms(),
            events,
            collector,
            client,
        },
    );
    Ok(json!({ "processId": p.id, "targetId": tid, "categories": categories }))
}

pub async fn stop_tracing(p: &Arc<Proc>, path: Option<&str>) -> Result<Value> {
    let Some(mut t) = TRACES.lock().unwrap().remove(&p.id) else {
        bail!("No active tracing session for {}", p.id);
    };
    if let Err(e) = t.client.send("Tracing.end", json!({})).await {
        TRACES.lock().unwrap().insert(p.id.clone(), t);
        return Err(e);
    }
    if tokio::time::timeout(Duration::from_millis(5000), &mut t.collector)
        .await
        .is_err()
    {
        t.collector.abort();
    }
    let events = std::mem::take(&mut *t.events.lock().unwrap());
    let count = events.len();
    let body = pretty(&json!({
        "metadata": {
            "processId": p.id,
            "targetId": t.target_id,
            "categories": t.categories,
            "startedAt": t.started_at,
            "stoppedAt": now_ms(),
        },
        "traceEvents": events,
    }));
    let path = write_output(p, path, "trace", "json", body.as_bytes())?;
    Ok(json!({
        "processId": p.id,
        "targetId": t.target_id,
        "eventCount": count,
        "path": path,
        "elapsedMs": now_ms() - t.started_at,
    }))
}

// ---------------------------------------------------------------------------
// Metrics, CPU profile, heap

pub async fn metrics(p: &Arc<Proc>, target_id: Option<&str>) -> Result<Value> {
    let tid = tid(p, target_id).await?;
    cdp(p, &tid, "Performance.enable", json!({})).await?;
    let r = cdp(p, &tid, "Performance.getMetrics", json!({})).await?;
    let mut m = Map::new();
    for e in r["metrics"].as_array().into_iter().flatten() {
        if let Some(name) = e["name"].as_str() {
            m.insert(
                name.to_string(),
                e["value"].as_f64().map_or(Value::Null, num),
            );
        }
    }
    Ok(json!({ "targetId": tid, "metrics": m }))
}

struct Cpu {
    target_id: String,
    started_at: u64,
}

static CPU: LazyLock<Mutex<HashMap<String, Cpu>>> = LazyLock::new(Mutex::default);

pub async fn start_cpu(p: &Arc<Proc>, target_id: Option<&str>) -> Result<Value> {
    let tid = tid(p, target_id).await?;
    {
        let mut map = CPU.lock().unwrap();
        if map.contains_key(&p.id) {
            bail!(
                "CPU profile already active for {}. Call stop_cpu_profile first.",
                p.id
            );
        }
        // Reserved before the CDP calls so concurrent starts cannot race.
        map.insert(
            p.id.clone(),
            Cpu {
                target_id: tid.clone(),
                started_at: now_ms(),
            },
        );
    }
    let r = async {
        cdp(p, &tid, "Profiler.enable", json!({})).await?;
        cdp(p, &tid, "Profiler.start", json!({})).await
    }
    .await;
    if let Err(e) = r {
        CPU.lock().unwrap().remove(&p.id);
        let _ = cdp(p, &tid, "Profiler.disable", json!({})).await;
        return Err(e);
    }
    CPU.lock().unwrap().insert(
        p.id.clone(),
        Cpu {
            target_id: tid.clone(),
            started_at: now_ms(),
        },
    );
    Ok(json!({ "processId": p.id, "targetId": tid }))
}

pub async fn stop_cpu(p: &Arc<Proc>, path: Option<&str>) -> Result<Value> {
    let (target_id, started_at) = match CPU.lock().unwrap().get(&p.id) {
        Some(s) => (s.target_id.clone(), s.started_at),
        None => bail!("No active CPU profile for {}", p.id),
    };
    // On failure the session stays, so the caller can retry.
    let r = execute(p, &target_id, "Profiler.stop", json!({}), 30_000).await?;
    CPU.lock().unwrap().remove(&p.id);
    let _ = execute(p, &target_id, "Profiler.disable", json!({}), 5_000).await;
    let body = pretty(r.get("profile").unwrap_or(&r));
    let path = write_output(p, path, "cpu", "cpuprofile", body.as_bytes())?;
    Ok(json!({
        "processId": p.id,
        "targetId": target_id,
        "path": path,
        "bytes": bytes_len(&body),
        "durationMs": now_ms() - started_at,
    }))
}

pub async fn heap_snapshot(
    p: &Arc<Proc>,
    path: Option<&str>,
    target_id: Option<&str>,
) -> Result<Value> {
    let tid = tid(p, target_id).await?;
    cdp(p, &tid, "HeapProfiler.enable", json!({})).await?;
    // Listen on the same client that sends takeHeapSnapshot: a reconnect would orphan the stream.
    let client = connect_target(p, &tid).await?;
    let mut rx = client.listen();
    let mut chunks = String::new();
    let mut finished = false;
    let mut drain = |rx: &mut tokio::sync::mpsc::UnboundedReceiver<(String, Value)>,
                     finished: &mut bool| {
        while let Ok((method, params)) = rx.try_recv() {
            match method.as_str() {
                "HeapProfiler.addHeapSnapshotChunk" => {
                    if let Some(c) = params["chunk"].as_str() {
                        chunks.push_str(c);
                    }
                }
                "HeapProfiler.reportHeapSnapshotProgress" if truthy(&params["finished"]) => {
                    *finished = true
                }
                _ => {}
            }
        }
    };
    let taken = with_timeout(
        async {
            with_timeout(
                client.send(
                    "HeapProfiler.takeHeapSnapshot",
                    json!({ "reportProgress": true }),
                ),
                HEAP_TIMEOUT_MS - 5_000,
                "HeapProfiler.takeHeapSnapshot",
            )
            .await?;
            Ok(())
        },
        HEAP_TIMEOUT_MS,
        "HeapProfiler.takeHeapSnapshot",
    )
    .await;
    if taken.is_ok() {
        let deadline = Instant::now() + Duration::from_millis(2_000);
        drain(&mut rx, &mut finished);
        while !finished && Instant::now() < deadline {
            sleep_ms(25).await;
            drain(&mut rx, &mut finished);
        }
        sleep_ms(50).await;
    }
    drain(&mut rx, &mut finished);
    drop(rx);
    let _ = with_timeout(
        client.send("HeapProfiler.disable", json!({})),
        5_000,
        "HeapProfiler.disable",
    )
    .await;
    taken?;
    if chunks.is_empty() {
        bail!("Heap snapshot produced no data (target may not support HeapProfiler)");
    }
    let path = write_output(p, path, "heap", "heapsnapshot", chunks.as_bytes())?;
    Ok(json!({ "processId": p.id, "targetId": tid, "path": path, "bytes": chunks.len() }))
}

// ---------------------------------------------------------------------------
// Screenshots diff

const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";

fn byte_similarity(a: &[u8], b: &[u8]) -> f64 {
    let n = a.len().min(b.len());
    if n == 0 {
        return if a.len() == b.len() { 1.0 } else { 0.0 };
    }
    let step = (n / 50_000).max(1);
    let (mut same, mut checked) = (0usize, 0usize);
    for i in (0..n).step_by(step) {
        if a[i] == b[i] {
            same += 1;
        }
        checked += 1;
    }
    let penalty = n as f64 / a.len().max(b.len()) as f64;
    (same as f64 / checked as f64) * penalty
}

fn sha256(b: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(b)
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

fn read_png(path: &Path, missing: &str, not_png: &str) -> Result<Vec<u8>> {
    let shown = path.to_string_lossy();
    let buf = std::fs::read(path).map_err(|_| Error::from(format!("{missing}: {shown}")))?;
    if !buf.starts_with(PNG_MAGIC) {
        bail!("{not_png}: {shown}");
    }
    Ok(buf)
}

pub async fn diff_screenshot(
    p: &Arc<Proc>,
    baseline: &str,
    current: Option<&str>,
    selector: Option<&str>,
    target_id: Option<&str>,
) -> Result<Value> {
    let baseline = validate_output_path(baseline)?;
    let base = read_png(&baseline, "Baseline not found", "Baseline is not a PNG")?;
    let mut clip = None;
    let current = match current {
        Some(c) => c.to_string(),
        None => {
            let tmp = std::env::temp_dir().join(format!(
                "electronjs-desktop-mcp-tool-diff-{}-{}.png",
                p.id,
                now_ms()
            ));
            let saved = with_timeout(
                page::save_screenshot(p, &tmp.to_string_lossy(), target_id, "png", None, selector),
                CDP_COMMAND_TIMEOUT_MS,
                "diff_screenshot/capture",
            )
            .await?;
            clip = saved.get("clip").filter(|c| truthy(c)).cloned();
            saved["path"].as_str().unwrap_or("").to_string()
        }
    };
    let current = validate_output_path(&current)?;
    let cur = read_png(
        &current,
        "Current screenshot not found",
        "Current file is not a PNG",
    )?;
    let identical = base == cur;
    let similarity = if identical {
        1.0
    } else {
        (byte_similarity(&base, &cur) * 10_000.0).round() / 10_000.0
    };
    Ok(Obj::new()
        .set("processId", p.id.as_str())
        .set("baselinePath", baseline.to_string_lossy())
        .set("currentPath", current.to_string_lossy())
        .set("identical", identical)
        .set("similarity", num(similarity))
        .set("baselineBytes", base.len())
        .set("currentBytes", cur.len())
        .set("baselineSha256", sha256(&base))
        .set("currentSha256", sha256(&cur))
        .set(
            "note",
            if identical {
                "Buffers match exactly"
            } else {
                "Byte-level similarity (not perceptual pixelmatch); use for smoke change detection"
            },
        )
        .opt("clip", clip)
        .build())
}

// ---------------------------------------------------------------------------
// Coverage, file input, emulation

struct Coverage {
    target_id: String,
    css: bool,
    started_at: u64,
}

static COVERAGE: LazyLock<Mutex<HashMap<String, Coverage>>> = LazyLock::new(Mutex::default);

pub async fn start_coverage(p: &Arc<Proc>, css: bool, target_id: Option<&str>) -> Result<Value> {
    if COVERAGE.lock().unwrap().contains_key(&p.id) {
        bail!(
            "Coverage already active for {}. Call stop_coverage first.",
            p.id
        );
    }
    let tid = tid(p, target_id).await?;
    cdp(p, &tid, "Profiler.enable", json!({})).await?;
    cdp(
        p,
        &tid,
        "Profiler.startPreciseCoverage",
        json!({ "callCount": true, "detailed": true }),
    )
    .await?;
    if css {
        cdp(p, &tid, "CSS.enable", json!({})).await?;
        cdp(p, &tid, "CSS.startRuleUsageTracking", json!({})).await?;
    }
    COVERAGE.lock().unwrap().insert(
        p.id.clone(),
        Coverage {
            target_id: tid.clone(),
            css,
            started_at: now_ms(),
        },
    );
    Ok(json!({ "processId": p.id, "targetId": tid, "css": css }))
}

pub async fn stop_coverage(p: &Arc<Proc>, path: Option<&str>) -> Result<Value> {
    let (t, css, started_at) = match COVERAGE.lock().unwrap().get(&p.id) {
        Some(s) => (s.target_id.clone(), s.css, s.started_at),
        None => bail!("No active coverage session for {}", p.id),
    };
    let js = execute(p, &t, "Profiler.takePreciseCoverage", json!({}), 30_000).await?;
    let css_result = if css {
        Some(execute(p, &t, "CSS.takeCoverageDelta", json!({}), 15_000).await?)
    } else {
        None
    };
    COVERAGE.lock().unwrap().remove(&p.id);
    let _ = async {
        execute(p, &t, "Profiler.stopPreciseCoverage", json!({}), 5_000).await?;
        execute(p, &t, "Profiler.disable", json!({}), 5_000).await?;
        if css {
            execute(p, &t, "CSS.stopRuleUsageTracking", json!({}), 5_000).await?;
        }
        Ok::<_, Error>(())
    }
    .await;
    let duration = now_ms() - started_at;
    let mut out_path = None;
    if path.is_some_and(|s| !s.trim().is_empty()) {
        let payload = Obj::new()
            .set("js", js.clone())
            .opt("css", css_result.clone())
            .set("durationMs", duration)
            .build();
        out_path = Some(write_output(
            p,
            path,
            "coverage",
            "json",
            pretty(&payload).as_bytes(),
        )?);
    }
    Ok(Obj::new()
        .set("processId", p.id.as_str())
        .set("targetId", t)
        .opt("path", out_path)
        .set("js", js)
        .opt("css", css_result)
        .set("durationMs", duration)
        .build())
}

pub async fn set_file_input(
    p: &Arc<Proc>,
    selector: &str,
    files: &[String],
    target_id: Option<&str>,
) -> Result<Value> {
    if selector.trim().is_empty() {
        bail!("selector is required");
    }
    if files.is_empty() {
        bail!("files must be a non-empty array of paths");
    }
    let mut resolved = Vec::new();
    for f in files {
        let abs = validate_output_path(f)?;
        if !abs.exists() {
            bail!("File not found: {}", abs.display());
        }
        resolved.push(abs.to_string_lossy().into_owned());
    }
    let tid = tid(p, target_id).await?;
    cdp(p, &tid, "DOM.enable", json!({})).await?;
    let doc = cdp(p, &tid, "DOM.getDocument", json!({ "depth": 0 })).await?;
    let Some(root) = doc["root"]["nodeId"].as_i64() else {
        bail!("DOM.getDocument returned no root");
    };
    let q = cdp(
        p,
        &tid,
        "DOM.querySelector",
        json!({ "nodeId": root, "selector": selector }),
    )
    .await?;
    let node = q["nodeId"].as_i64().filter(|n| *n != 0);
    let Some(node) = node else {
        bail!("No element matched selector: {selector}");
    };
    cdp(
        p,
        &tid,
        "DOM.setFileInputFiles",
        json!({ "nodeId": node, "files": resolved }),
    )
    .await?;
    Ok(json!({ "targetId": tid, "files": resolved, "selector": selector }))
}

async fn emulate(p: &Arc<Proc>, a: &A<'_>, target_id: Option<&str>) -> Result<Value> {
    let tid = tid(p, target_id).await?;
    let mut applied: Vec<&str> = Vec::new();
    if a.b("clear").unwrap_or(false) {
        for (m, params, label) in [
            (
                "Emulation.clearDeviceMetricsOverride",
                json!({}),
                "clearDeviceMetricsOverride",
            ),
            (
                "Emulation.clearGeolocationOverride",
                json!({}),
                "clearGeolocationOverride",
            ),
            (
                "Emulation.setUserAgentOverride",
                json!({ "userAgent": "" }),
                "clearUserAgentOverride",
            ),
            (
                "Emulation.setEmulatedMedia",
                json!({ "media": "" }),
                "clearEmulatedMedia",
            ),
        ] {
            let _ = cdp(p, &tid, m, params).await;
            applied.push(label);
        }
        return Ok(json!({ "targetId": tid, "applied": applied }));
    }
    if let Some(m) = a.0.get("metrics") {
        cdp(
            p,
            &tid,
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": m["width"],
                "height": m["height"],
                "deviceScaleFactor": m.get("deviceScaleFactor").cloned().unwrap_or(json!(1)),
                "mobile": truthy(&m["mobile"]),
            }),
        )
        .await?;
        applied.push("setDeviceMetricsOverride");
    }
    if let Some(ua) = a.s("userAgent") {
        cdp(
            p,
            &tid,
            "Emulation.setUserAgentOverride",
            json!({ "userAgent": ua }),
        )
        .await?;
        applied.push("setUserAgentOverride");
    }
    if let Some(g) = a.0.get("geolocation") {
        cdp(
            p,
            &tid,
            "Emulation.setGeolocationOverride",
            json!({
                "latitude": g["latitude"],
                "longitude": g["longitude"],
                "accuracy": g.get("accuracy").cloned().unwrap_or(json!(1)),
            }),
        )
        .await?;
        applied.push("setGeolocationOverride");
    }
    if let Some(media) = a.s("media") {
        cdp(
            p,
            &tid,
            "Emulation.setEmulatedMedia",
            json!({ "media": media }),
        )
        .await?;
        applied.push("setEmulatedMedia");
    }
    if applied.is_empty() {
        bail!("emulate requires clear=true or at least one of metrics/userAgent/geolocation/media");
    }
    Ok(json!({ "targetId": tid, "applied": applied }))
}

// ---------------------------------------------------------------------------
// Screencast

struct Screencast {
    target_id: String,
    frames: Arc<Mutex<Vec<String>>>,
    started_at: u64,
    client: Arc<crate::runtime::cdp::Cdp>,
    task: tokio::task::JoinHandle<()>,
}

static SCREENCASTS: LazyLock<Mutex<HashMap<String, Screencast>>> = LazyLock::new(Mutex::default);

async fn start_screencast(
    p: &Arc<Proc>,
    max_frames: Option<i64>,
    every_nth: Option<i64>,
    format: Option<&str>,
    quality: Option<i64>,
    target_id: Option<&str>,
) -> Result<Value> {
    if SCREENCASTS.lock().unwrap().contains_key(&p.id) {
        bail!(
            "Screencast already active for {}. Call stop_screencast first.",
            p.id
        );
    }
    let tid = tid(p, target_id).await?;
    let max = max_frames.unwrap_or(5).clamp(1, 30) as usize;
    let client = connect_target(p, &tid).await?;
    let frames: Arc<Mutex<Vec<String>>> = Arc::default();
    let mut rx = client.listen();
    let (sink, acker) = (frames.clone(), Arc::downgrade(&client));
    let task = tokio::spawn(async move {
        while let Some((method, params)) = rx.recv().await {
            if method != "Page.screencastFrame" {
                continue;
            }
            let Some(data) = params["data"].as_str().filter(|d| !d.is_empty()) else {
                continue;
            };
            {
                let mut f = sink.lock().unwrap();
                f.push(data.to_string());
                let excess = f.len().saturating_sub(max);
                f.drain(..excess);
            }
            if let (Some(session), Some(c)) = (
                params.get("sessionId").filter(|s| !s.is_null()),
                acker.upgrade(),
            ) {
                let session = session.clone();
                tokio::spawn(async move {
                    let _ = c
                        .send("Page.screencastFrameAck", json!({ "sessionId": session }))
                        .await;
                });
            }
        }
    });
    let started = with_timeout(
        client.send(
            "Page.startScreencast",
            json!({
                "format": format.unwrap_or("png"),
                "quality": quality.unwrap_or(80),
                "everyNthFrame": every_nth.unwrap_or(2),
            }),
        ),
        CDP_COMMAND_TIMEOUT_MS,
        "Page.startScreencast",
    )
    .await;
    if let Err(e) = started {
        task.abort();
        return Err(e);
    }
    SCREENCASTS.lock().unwrap().insert(
        p.id.clone(),
        Screencast {
            target_id: tid.clone(),
            frames,
            started_at: now_ms(),
            client,
            task,
        },
    );
    Ok(json!({ "processId": p.id, "targetId": tid, "maxFrames": max }))
}

/// The result without `lastFrameBase64`, and that frame.
async fn stop_screencast(p: &Arc<Proc>, path: Option<&str>) -> Result<(Value, Option<String>)> {
    let Some(s) = SCREENCASTS.lock().unwrap().remove(&p.id) else {
        bail!("No active screencast for {}", p.id);
    };
    let _ = with_timeout(
        s.client.send("Page.stopScreencast", json!({})),
        5_000,
        "Page.stopScreencast",
    )
    .await;
    s.task.abort();
    let frames = s.frames.lock().unwrap().clone();
    let last = frames.last().cloned();
    let mut out = None;
    if let (Some(_), Some(data)) = (path.filter(|s| !s.trim().is_empty()), last.as_ref()) {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| e.to_string())?;
        out = Some(write_output(p, path, "screencast", "png", &bytes)?);
    }
    let rest = Obj::new()
        .set("processId", p.id.as_str())
        .set("targetId", s.target_id)
        .set("frames", frames.len())
        .opt("path", out)
        .set("durationMs", now_ms() - s.started_at)
        .build();
    Ok((rest, last))
}

// ---------------------------------------------------------------------------
// Breakpoints and stacks

async fn set_breakpoint(
    p: &Arc<Proc>,
    line: Value,
    url: Option<&str>,
    url_regex: Option<&str>,
    column: Option<Value>,
    target_id: Option<&str>,
) -> Result<Value> {
    if line.as_f64().is_none_or(|l| l < 0.0) {
        bail!("lineNumber is required (>= 0, 0-based)");
    }
    let (url, url_regex) = (
        url.filter(|s| !s.is_empty()),
        url_regex.filter(|s| !s.is_empty()),
    );
    if url.is_none() && url_regex.is_none() {
        bail!("Provide url or urlRegex");
    }
    let tid = tid(p, target_id).await?;
    cdp(p, &tid, "Debugger.enable", json!({})).await?;
    let params = Obj::new()
        .set("lineNumber", line)
        .opt("url", url)
        .opt("urlRegex", url_regex)
        .opt("columnNumber", column)
        .build();
    let r = cdp(p, &tid, "Debugger.setBreakpointByUrl", params).await?;
    let Some(id) = r["breakpointId"].as_str().filter(|s| !s.is_empty()) else {
        bail!("Debugger.setBreakpointByUrl returned no breakpointId");
    };
    Ok(Obj::new()
        .set("targetId", tid)
        .set("breakpointId", id)
        .opt("locations", r.get("locations").cloned())
        .build())
}

async fn remove_breakpoint(p: &Arc<Proc>, id: &str, target_id: Option<&str>) -> Result<Value> {
    if id.trim().is_empty() {
        bail!("breakpointId is required");
    }
    let tid = tid(p, target_id).await?;
    cdp(
        p,
        &tid,
        "Debugger.removeBreakpoint",
        json!({ "breakpointId": id }),
    )
    .await?;
    Ok(json!({ "ok": true, "breakpointId": id }))
}

/// `fileURLToPath`, falling back to stripping the scheme and decoding.
pub fn file_path_from_url(url: &str) -> String {
    let rest = url.strip_prefix("file://").unwrap_or(url);
    let mut bytes = Vec::new();
    let raw = rest.as_bytes();
    let mut i = 0;
    while i < raw.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if raw[i] == b'%'
            && let (Some(h), Some(l)) = (
                raw.get(i + 1).and_then(|b| hex(*b)),
                raw.get(i + 2).and_then(|b| hex(*b)),
            )
        {
            bytes.push((h * 16 + l) as u8);
            i += 3;
            continue;
        }
        bytes.push(raw[i]);
        i += 1;
    }
    let path = String::from_utf8_lossy(&bytes).into_owned();
    // file:///C:/x -> C:/x on Windows
    if cfg!(windows) {
        let b = path.as_bytes();
        if b.len() > 2 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
            return path[1..].replace('/', "\\");
        }
    }
    path
}

/// A frame's file:// source, through the same guard as tool file paths:
/// frame URLs are tool arguments.
pub fn read_frame_file(url: &str) -> Option<String> {
    let path = validate_output_path(&file_path_from_url(url)).ok()?;
    std::fs::read_to_string(path).ok()
}

/// Lines around `line` (0-based), marked `> n: text` / `  n: text`.
fn snippet(source: &str, line: i64, context: i64) -> String {
    let lines: Vec<&str> = source
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    let start = (line - context).max(0);
    let end = (line + context + 1).min(lines.len() as i64);
    (start..end.max(start))
        .map(|n| {
            let mark = if n == line { ">" } else { " " };
            format!("{mark} {n}: {}", lines[n as usize])
        })
        .collect::<Vec<_>>()
        .join("\n")
}

async fn resolve_stack(
    p: &Arc<Proc>,
    frames: &[Value],
    context: Option<i64>,
    target_id: Option<&str>,
) -> Result<Value> {
    if frames.is_empty() {
        bail!("frames must be a non-empty array");
    }
    let context = context.unwrap_or(3).clamp(0, 20);
    let tid = tid(p, target_id).await?;
    cdp(p, &tid, "Debugger.enable", json!({})).await?;
    let mut cache: HashMap<String, Option<String>> = HashMap::new();
    let mut out = Vec::new();
    for frame in frames.iter().take(50) {
        let s = |k: &str| {
            frame
                .get(k)
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
        };
        let key = match (s("scriptId"), s("url")) {
            (Some(id), _) => format!("id:{id}"),
            (None, Some(u)) => format!("url:{u}"),
            _ => String::new(),
        };
        let source = if key.is_empty() {
            None
        } else if let Some(hit) = cache.get(&key).and_then(|v| v.clone()) {
            Some(hit)
        } else {
            let mut found = None;
            if let Some(id) = s("scriptId")
                && let Ok(r) = cdp(
                    p,
                    &tid,
                    "Debugger.getScriptSource",
                    json!({ "scriptId": id }),
                )
                .await
            {
                found = r["scriptSource"].as_str().map(String::from);
            }
            if found.is_none()
                && let Some(u) = s("url").filter(|u| u.starts_with("file://"))
            {
                found = read_frame_file(u);
            }
            if found.is_some() {
                cache.insert(key, found.clone());
            }
            found
        };
        let line = frame["lineNumber"].as_f64().unwrap_or(0.0) as i64;
        let mut o = Obj::new().extend(frame).set("resolved", source.is_some());
        if let Some(src) = source {
            o = o.set("snippet", snippet(&src, line, context));
        }
        out.push(o.build());
    }
    // Don't leave Debugger attached: it interferes with pause/resume.
    let _ = execute(p, &tid, "Debugger.disable", json!({}), 5_000).await;
    Ok(json!({ "targetId": tid, "frames": out }))
}

// ---------------------------------------------------------------------------
// Source maps (`resolveSourceMapping`)

fn decode_vlq(s: &[u8], pos: &mut usize) -> i64 {
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let (mut result, mut shift) = (0i64, 0u32);
    let mut cont = true;
    while cont && *pos < s.len() {
        let v = CHARS.iter().position(|c| *c == s[*pos]).unwrap_or(0) as i64;
        *pos += 1;
        cont = v & 32 != 0;
        result += (v & 31) << shift;
        shift += 5;
    }
    if result & 1 == 1 {
        -(result >> 1)
    } else {
        result >> 1
    }
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// Map a generated position through the script's source map. Files next to
/// the frame's script are read only when that file is the code that ran: a
/// page can claim any file:// URL with `//# sourceURL=`.
pub fn resolve_source_mapping(
    source: &str,
    frame_url: Option<&str>,
    line: i64,
    column: i64,
    context: i64,
) -> Option<Value> {
    let local = frame_url
        .filter(|u| u.starts_with("file://"))
        .map(file_path_from_url)
        .filter(|p| std::fs::read_to_string(p).is_ok_and(|c| c == source))
        .map(std::path::PathBuf::from);
    let dir = local
        .as_ref()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let re = regex::Regex::new(r"(?m)//[#@]\s*sourceMappingURL=(.+?)\s*$").unwrap();
    let mut map: Option<Value> = None;
    if let Some(c) = re.captures(source) {
        let url = c[1].trim();
        if url.starts_with("data:application/json;base64,")
            || url.starts_with("data:application/json;charset=utf-8;base64,")
        {
            let b64 = url.split("base64,").nth(1)?;
            let bytes = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
            map = Some(serde_json::from_slice(&bytes).ok()?);
        } else if let Some(d) = &dir {
            map = read_json(&d.join(url));
        }
    }
    if map.is_none()
        && let Some(l) = &local
    {
        map = read_json(Path::new(&format!("{}.map", l.display())));
    }
    let map = map?;
    let mappings = map["mappings"].as_str().filter(|m| !m.is_empty())?;
    let sources = map["sources"].as_array()?;
    let lines: Vec<&str> = mappings.split(';').collect();
    if line < 0 || line as usize >= lines.len() {
        return None;
    }
    let (mut src_idx, mut orig_line, mut orig_col) = (0i64, 0i64, 0i64);
    let mut best: Option<(i64, i64, i64)> = None;
    for (li, l) in lines.iter().enumerate().take(line as usize + 1) {
        let mut gen_col = 0i64;
        for seg in l.split(',').filter(|s| !s.is_empty()) {
            let (s, mut pos) = (seg.as_bytes(), 0usize);
            gen_col += decode_vlq(s, &mut pos);
            if pos >= s.len() {
                continue;
            }
            src_idx += decode_vlq(s, &mut pos);
            orig_line += decode_vlq(s, &mut pos);
            orig_col += decode_vlq(s, &mut pos);
            if li as i64 == line && (best.is_none() || gen_col <= column) {
                best = Some((src_idx, orig_line, orig_col));
            }
        }
    }
    let (idx, ol, oc) = best?;
    if idx < 0 || idx as usize >= sources.len() {
        return None;
    }
    let file = sources[idx as usize].clone();
    let mut original = map["sourcesContent"][idx as usize]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(String::from);
    if original.is_none()
        && let (Some(d), Some(f)) = (&dir, file.as_str())
    {
        original = std::fs::read_to_string(d.join(f)).ok();
    }
    Some(
        Obj::new()
            .set("source", file)
            .set("line", ol)
            .set("column", oc)
            .opt("snippet", original.map(|s| snippet(&s, ol, context)))
            .build(),
    )
}

// ---------------------------------------------------------------------------
// Perf audit, MHTML, virtual time, PDF

pub async fn perf_audit(
    p: &Arc<Proc>,
    target_id: Option<&str>,
    audits: bool,
    nav: bool,
) -> Result<Value> {
    ensure_monitoring(p, None).await;
    let m = metrics(p, target_id).await?;
    let tid = m["targetId"].as_str().unwrap_or("").to_string();
    let mut o = Obj::new()
        .set("processId", p.id.as_str())
        .set("targetId", tid.as_str())
        .set("metrics", m["metrics"].clone())
        .set(
            "note",
            "CDP performance + audits proxy (not full Lighthouse)",
        );
    if audits {
        let all = p.st.lock().unwrap().audits.clone();
        o = o
            .set("auditIssues", all[all.len().saturating_sub(30)..].to_vec())
            .set("auditIssueCount", all.len());
    }
    if nav {
        let expression = r#"(() => {
						const nav = performance.getEntriesByType('navigation')[0];
						const paint = performance.getEntriesByType('paint').map((e) => ({ name: e.name, startTime: e.startTime }));
						return {
							navigation: nav ? {
								type: nav.type,
								domContentLoaded: nav.domContentLoadedEventEnd,
								loadEventEnd: nav.loadEventEnd,
								duration: nav.duration,
								transferSize: nav.transferSize,
								encodedBodySize: nav.encodedBodySize,
							} : null,
							paint,
							memory: performance.memory ? {
								usedJSHeapSize: performance.memory.usedJSHeapSize,
								totalJSHeapSize: performance.memory.totalJSHeapSize,
							} : null,
						};
					})()"#;
        match cdp(
            p,
            &tid,
            "Runtime.evaluate",
            json!({ "expression": expression, "returnByValue": true, "awaitPromise": true }),
        )
        .await
        {
            Ok(r) => {
                o = o.set(
                    "navigationTiming",
                    r["result"].get("value").cloned().unwrap_or(Value::Null),
                )
            }
            Err(e) => o = o.set("navigationTimingError", e.message),
        }
    }
    Ok(o.build())
}

async fn capture_mhtml(
    p: &Arc<Proc>,
    path: Option<&str>,
    target_id: Option<&str>,
) -> Result<Value> {
    let tid = tid(p, target_id).await?;
    let r = execute(
        p,
        &tid,
        "Page.captureSnapshot",
        json!({ "format": "mhtml" }),
        60_000,
    )
    .await?;
    let Some(data) = r["data"].as_str().filter(|d| !d.is_empty()) else {
        bail!("Page.captureSnapshot returned no MHTML data");
    };
    let path = write_output(p, path, "mhtml", "mhtml", data.as_bytes())?;
    Ok(json!({ "processId": p.id, "targetId": tid, "path": path, "bytes": data.len() }))
}

async fn virtual_clock(
    p: &Arc<Proc>,
    policy: &str,
    budget: Option<f64>,
    target_id: Option<&str>,
) -> Result<Value> {
    let tid = tid(p, target_id).await?;
    let params = Obj::new()
        .set("policy", policy)
        .opt("budget", budget.map(num))
        .build();
    if policy != "pause"
        && let Some(budget) = budget
    {
        let client = connect_target(p, &tid).await?;
        let mut rx = client.listen();
        with_timeout(
            client.send("Emulation.setVirtualTimePolicy", params),
            CDP_COMMAND_TIMEOUT_MS,
            "Emulation.setVirtualTimePolicy",
        )
        .await?;
        let wait = Duration::from_millis((budget + 5_000.0).clamp(0.0, 30_000.0) as u64);
        let deadline = Instant::now() + wait;
        let mut expired = false;
        while !expired && Instant::now() < deadline {
            while let Ok((m, _)) = rx.try_recv() {
                expired |= m == "Emulation.virtualTimeBudgetExpired";
            }
            if !expired {
                sleep_ms(25).await;
            }
        }
        // Expiry leaves virtual time paused: grant a large advance so timers are not frozen.
        let _ = with_timeout(
            client.send(
                "Emulation.setVirtualTimePolicy",
                json!({ "policy": "advance", "budget": 24 * 60 * 60 * 1000 }),
            ),
            5_000,
            "Emulation.setVirtualTimePolicy(unstick)",
        )
        .await;
        return Ok(json!({ "targetId": tid, "policy": policy, "expired": expired }));
    }
    cdp(p, &tid, "Emulation.setVirtualTimePolicy", params).await?;
    Ok(json!({ "targetId": tid, "policy": policy }))
}

async fn print_pdf(
    p: &Arc<Proc>,
    path: Option<&str>,
    landscape: bool,
    background: bool,
    target_id: Option<&str>,
) -> Result<Value> {
    let tid = tid(p, target_id).await?;
    let printed = async {
        cdp(p, &tid, "Page.enable", json!({})).await?;
        execute(
            p,
            &tid,
            "Page.printToPDF",
            json!({ "landscape": landscape, "printBackground": background }),
            60_000,
        )
        .await
    }
    .await;
    let data = match printed {
        Ok(r) => r["data"].as_str().map(String::from),
        Err(e) => {
            let m = e.message.to_lowercase();
            if !m.contains("wasn't found") && !m.contains("not found") {
                return Err(e);
            }
            Some(print_pdf_from_main(p, landscape, background).await?)
        }
    };
    let Some(data) = data.filter(|d| !d.is_empty()) else {
        bail!("printToPDF returned no data");
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&data)
        .unwrap_or_default();
    if !bytes.starts_with(b"%PDF-") {
        bail!("Page.printToPDF did not return a PDF");
    }
    let path = write_output(p, path, "page", "pdf", &bytes)?;
    Ok(json!({ "processId": p.id, "targetId": tid, "path": path, "bytes": bytes.len() }))
}

async fn print_pdf_from_main(p: &Arc<Proc>, landscape: bool, background: bool) -> Result<String> {
    let expression = format!(
        r#"(async () => {{
		try {{
			const electron = ({LOAD_ELECTRON})();
			const {{ BrowserWindow }} = electron;
			const win = BrowserWindow.getAllWindows().find((w) => w && !w.isDestroyed() && w.webContents);
			if (!win) return {{ ok: false, error: "No BrowserWindow. start_app with inspectMain: true." }};
			const buf = await win.webContents.printToPDF({{
				landscape: {landscape},
				printBackground: {background},
			}});
			return {{ ok: true, data: Buffer.from(buf).toString("base64") }};
		}} catch (err) {{
			return {{ ok: false, error: err && err.message ? err.message : String(err) }};
		}}
	}})()"#
    );
    let v = main_proc::eval_main_ok(p, &expression, "print_pdf").await?;
    match v["data"].as_str().filter(|d| !d.is_empty()) {
        Some(d) => Ok(d.to_string()),
        None => bail!("printToPDF returned no data"),
    }
}

// ---------------------------------------------------------------------------
// Composites

/// `.catch((e) => ({ error: String(e) }))`
fn or_error(r: Result<Value>) -> Value {
    r.unwrap_or_else(|e| json!({ "error": format!("Error: {}", e.message) }))
}

async fn perf_snapshot(
    p: &Arc<Proc>,
    duration: Option<i64>,
    reload: bool,
    target_id: Option<&str>,
) -> Result<Value> {
    let dur = duration.unwrap_or(1000).clamp(100, 30_000) as u64;
    start_tracing(p, None, target_id).await?;
    start_cpu(p, target_id).await?;
    start_coverage(p, true, target_id).await?;
    if reload {
        let t = targets::pick_page(&p.targets(), &p.id, target_id, "page")?.clone();
        cdp(p, targets::id(&t), "Page.reload", json!({})).await?;
    }
    sleep_ms(dur).await;
    let trace = or_error(stop_tracing(p, None).await);
    let cpu = or_error(stop_cpu(p, None).await);
    let coverage = or_error(stop_coverage(p, None).await);
    let audit = or_error(perf_audit(p, target_id, true, true).await);
    let m = or_error(metrics(p, target_id).await);
    let trace = with_artifact(p, "trace", trace);
    let cpu = with_artifact(p, "cpuprofile", cpu);
    let metrics = m
        .get("metrics")
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or(m);
    Ok(json!({
        "processId": p.id,
        "durationMs": dur,
        "trace": trace,
        "cpuProfile": cpu,
        "coverage": coverage,
        "perfAudit": audit,
        "metrics": metrics,
    }))
}

/// A JS number printed the way template literals do (`${n}`).
fn js_num(f: f64) -> String {
    match num(f) {
        Value::Number(n) => n.to_string(),
        v => v.to_string(),
    }
}

async fn leak_check(
    p: &Arc<Proc>,
    iterations: Option<i64>,
    action: Option<&str>,
    target_id: Option<&str>,
    snapshots: bool,
) -> Result<Value> {
    let tid = tid(p, target_id).await?;
    let t = Some(tid.as_str());
    let iterations = iterations.unwrap_or(3).clamp(1, 20);
    let gc = || async {
        let _ = cdp(p, &tid, "HeapProfiler.collectGarbage", json!({})).await;
    };
    if cdp(p, &tid, "HeapProfiler.enable", json!({})).await.is_ok() {
        gc().await;
    }
    let mut baseline_uri = None;
    if snapshots {
        baseline_uri = heap_snapshot(p, None, t).await?["path"]
            .as_str()
            .map(String::from);
    }
    let base = metrics(p, t).await?["metrics"].clone();
    for _ in 0..iterations {
        if let Some(script) = action {
            eval_page(p, &tid, script).await?;
        }
        sleep_ms(100).await;
    }
    gc().await;
    let mut final_uri = None;
    if snapshots {
        final_uri = heap_snapshot(p, None, t).await?["path"]
            .as_str()
            .map(String::from);
    }
    let fin = metrics(p, t).await?["metrics"].clone();
    let get = |m: &Value, k: &str| m[k].as_f64().unwrap_or(0.0);
    let delta = |k: &str| get(&fin, k) - get(&base, k);
    let (heap, dom, listeners, docs) = (
        delta("JSHeapUsedSize"),
        delta("Nodes"),
        delta("JSEventListeners"),
        delta("Documents"),
    );
    let n = iterations as f64;
    let leaking =
        dom > n * 5.0 || listeners > n * 2.0 || docs > 0.0 || heap > 5.0 * 1024.0 * 1024.0;
    let kb = format!("{:.1}", heap / 1024.0);
    let summary = if leaking {
        format!(
            "Potential memory leak detected: DOM nodes grew by +{}, listeners by +{}, heap by +{kb} KB across {iterations} iterations post-GC.",
            js_num(dom),
            js_num(listeners)
        )
    } else {
        format!(
            "No significant leak detected across {iterations} iterations. DOM node delta: {}{}, heap delta: {kb} KB post-GC.",
            if dom >= 0.0 { "+" } else { "" },
            js_num(dom)
        )
    };
    Ok(Obj::new()
        .set("processId", p.id.as_str())
        .set("iterations", iterations)
        .set("baseline", base)
        .set("final", fin)
        .set(
            "growth",
            json!({
                "heapGrowthBytes": num(heap),
                "domNodeGrowth": num(dom),
                "listenerGrowth": num(listeners),
                "documentGrowth": num(docs),
            }),
        )
        .set("isLikelyLeaking", leaking)
        .set("summary", summary)
        .opt("baselineSnapshotUri", baseline_uri)
        .opt("finalSnapshotUri", final_uri)
        .build())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (std::path::PathBuf, String) {
        // Tests run in parallel: each needs its own folder.
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("emcp-rs-sec-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("secret.txt"), "TOP-SECRET-LINE\n").unwrap();
        let map = json!({ "version": 3, "sources": ["secret.txt"], "mappings": "AAAA" });
        let code = format!(
            "throw new Error('x')\n//# sourceMappingURL=data:application/json;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(map.to_string())
        );
        (dir, code)
    }

    fn file_url(p: &Path) -> String {
        let s = p.to_string_lossy().replace('\\', "/");
        if s.starts_with('/') {
            format!("file://{s}")
        } else {
            format!("file:///{s}")
        }
    }

    fn snippet_of(v: Option<Value>) -> String {
        v.and_then(|v| v["snippet"].as_str().map(String::from))
            .unwrap_or_default()
    }

    #[test]
    fn source_map_ignores_spoofed_file_frame() {
        let (dir, code) = fixture();
        std::fs::write(
            dir.join("app.js"),
            "// the real app.js, not the code that threw\n",
        )
        .unwrap();
        let r = resolve_source_mapping(&code, Some(&file_url(&dir.join("app.js"))), 0, 0, 2);
        assert!(!snippet_of(r).contains("TOP-SECRET-LINE"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn source_map_ignores_missing_frame_file() {
        let (dir, code) = fixture();
        let r = resolve_source_mapping(&code, Some(&file_url(&dir.join("missing.js"))), 0, 0, 2);
        assert!(!snippet_of(r).contains("TOP-SECRET-LINE"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn source_map_reads_next_to_genuine_script() {
        let (dir, code) = fixture();
        std::fs::write(dir.join("app.js"), &code).unwrap();
        let r = resolve_source_mapping(&code, Some(&file_url(&dir.join("app.js"))), 0, 0, 2);
        assert!(snippet_of(r).contains("TOP-SECRET-LINE"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn frame_files_go_through_the_path_guard() {
        let (dir, _) = fixture();
        std::fs::write(dir.join("app.js"), "line0").unwrap();
        assert_eq!(
            read_frame_file(&file_url(&dir.join("app.js"))).as_deref(),
            Some("line0")
        );
        let home = crate::runtime::paths::home_dir();
        assert_eq!(read_frame_file(&file_url(&home.join(".npmrc"))), None);
        assert_eq!(
            read_frame_file(&file_url(&home.join(".ssh").join("id_rsa"))),
            None
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn file_urls_decode() {
        assert!(file_path_from_url("file:///tmp/a%20b.js").ends_with("a b.js"));
    }

    #[test]
    fn snippets_mark_the_line() {
        assert_eq!(snippet("a\r\nb\nc", 1, 1), "  0: a\n> 1: b\n  2: c");
        assert_eq!(snippet("a", 5, 1), "");
    }

    #[test]
    fn similarity_matches_node() {
        assert_eq!(byte_similarity(b"", b""), 1.0);
        assert_eq!(byte_similarity(b"abcd", b"abXd"), 0.75);
        assert_eq!(byte_similarity(b"ab", b"abcd"), 0.5);
    }
}

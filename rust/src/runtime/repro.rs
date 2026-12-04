//! `repro_bundle` and `ipc_fuzz_and_verify`: the composites of
//! composite-tools.ts that need the main-process tools.

use crate::runtime::artifacts;
use crate::runtime::main_proc;
use crate::runtime::main_tools::{ipc_infer, ipc_invoke};
use crate::runtime::network::entries_to_har;
use crate::runtime::page::{self, page_target};
use crate::runtime::paths::validate_output_path;
use crate::runtime::process::{Proc, ensure_monitoring, execute, update_targets};
use crate::runtime::secrets;
use crate::runtime::targets::{self, pick_page};
use crate::runtime::util::{Obj, Result, iso, now_ms, pretty, with_timeout};
use base64::Engine;
use serde_json::{Value, json};
use std::sync::Arc;

// ---------------------------------------------------------------------------
// Zip

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// A PKZip archive of the files. Entries are stored, not deflated.
// shortcut: entries stored uncompressed (Node deflates them), add flate2 when bundle size matters
pub fn zip_archive(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let (mut local, mut central) = (Vec::new(), Vec::new());
    for (name, data) in files {
        let name = name.replace('\\', "/");
        let (crc, len) = (crc32(data), data.len() as u32);
        let offset = local.len() as u32;
        let u16le = |v: &mut Vec<u8>, n: u16| v.extend_from_slice(&n.to_le_bytes());
        let u32le = |v: &mut Vec<u8>, n: u32| v.extend_from_slice(&n.to_le_bytes());
        u32le(&mut local, 0x0403_4b50);
        u16le(&mut local, 20); // version needed
        u16le(&mut local, 0); // flags
        u16le(&mut local, 0); // method: stored
        u16le(&mut local, 0); // time
        u16le(&mut local, 0); // date
        u32le(&mut local, crc);
        u32le(&mut local, len);
        u32le(&mut local, len);
        u16le(&mut local, name.len() as u16);
        u16le(&mut local, 0); // extra
        local.extend_from_slice(name.as_bytes());
        local.extend_from_slice(data);

        u32le(&mut central, 0x0201_4b50);
        u16le(&mut central, 20); // version made by
        u16le(&mut central, 20); // version needed
        u16le(&mut central, 0);
        u16le(&mut central, 0);
        u16le(&mut central, 0);
        u16le(&mut central, 0);
        u32le(&mut central, crc);
        u32le(&mut central, len);
        u32le(&mut central, len);
        u16le(&mut central, name.len() as u16);
        u16le(&mut central, 0); // extra
        u16le(&mut central, 0); // comment
        u16le(&mut central, 0); // disk
        u16le(&mut central, 0); // internal attributes
        u32le(&mut central, 0); // external attributes
        u32le(&mut central, offset);
        central.extend_from_slice(name.as_bytes());
    }
    let mut out = local;
    let central_offset = out.len() as u32;
    let central_size = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]); // disk numbers
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&central_size.to_le_bytes());
    out.extend_from_slice(&central_offset.to_le_bytes());
    out.extend_from_slice(&[0, 0]); // comment length
    out
}

/// `new Date(ms).toUTCString()`, e.g. `Thu, 04 Dec 2026 10:00:00 GMT`.
fn utc_string(ms: u64) -> String {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let stamp = iso(ms); // 2026-12-04T10:00:00.000Z
    let num = |r: std::ops::Range<usize>| stamp[r].parse::<usize>().unwrap_or(0);
    let weekday = DAYS[((ms / 86_400_000 + 4) % 7) as usize];
    format!(
        "{weekday}, {:02} {} {:04} {} GMT",
        num(8..10),
        MONTHS[num(5..7).clamp(1, 12) - 1],
        num(0..4),
        &stamp[11..19]
    )
}

// ---------------------------------------------------------------------------
// repro_bundle

/// A JS string for display: `undefined` for a missing value.
fn shown(v: &Value) -> String {
    match v {
        Value::Null => "undefined".to_string(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn or<'a>(v: &'a Value, fallback: &'a str) -> &'a str {
    v.as_str().filter(|s| !s.is_empty()).unwrap_or(fallback)
}

pub async fn repro_bundle(
    p: &Arc<Proc>,
    output_path: Option<&str>,
    notes: Option<&str>,
    target_id: Option<&str>,
) -> Result<Value> {
    update_targets(p, false, 500).await?;
    let target = page_target(p, target_id, "page").await?;
    let tid = targets::id(&target).to_string();
    const STEP_MS: u64 = 5000;

    let screenshot: Vec<u8> = with_timeout(
        async { page::capture_screenshot(p, Some(&tid), "png", None, None).await },
        STEP_MS,
        "captureScreenshot",
    )
    .await
    .ok()
    .and_then(|s| {
        base64::engine::general_purpose::STANDARD
            .decode(s.data)
            .ok()
    })
    .unwrap_or_default();

    let mhtml = with_timeout(
        async {
            let r = execute(
                p,
                &tid,
                "Page.captureSnapshot",
                json!({ "format": "mhtml" }),
                60_000,
            )
            .await?;
            Ok(r["data"].as_str().unwrap_or("").to_string())
        },
        STEP_MS,
        "captureMhtml",
    )
    .await
    .unwrap_or_default();

    let har = with_timeout(
        async {
            ensure_monitoring(p, None).await;
            let entries = p.st.lock().unwrap().network.clone();
            Ok(pretty(&entries_to_har(&entries)))
        },
        STEP_MS,
        "exportHar",
    )
    .await
    .unwrap_or_default();

    let errors: Vec<_> = p
        .console()
        .into_iter()
        .filter(|c| c.level == "error" || c.level == "warning")
        .collect();

    let default_health = json!({ "status": "healthy", "memory": {}, "crashes": [], "hangs": [] });
    // The health check runs in the main process, so it must not name the page target.
    let health = with_timeout(
        main_proc::process_health(p, None),
        STEP_MS,
        "getProcessHealth",
    )
    .await
    .unwrap_or(default_health);
    let main_state = match p.inspect_port {
        Some(_) => with_timeout(
            crate::runtime::main_tools::main_state(p),
            STEP_MS,
            "getMainState",
        )
        .await
        .ok(),
        None => None,
    };
    let page_info = with_timeout(page::page_info(p, Some(&tid)), STEP_MS, "getPageInfo")
        .await
        .ok();

    let failed: Vec<Value> =
        p.st.lock()
            .unwrap()
            .network
            .iter()
            .filter(|n| n["event"] == "failed" || n["status"].as_f64().is_some_and(|s| s >= 400.0))
            .cloned()
            .collect();

    let uptime = health
        .get("uptimeSeconds")
        .filter(|v| page::truthy(v))
        .cloned();
    let manifest = Obj::new()
        .set("createdAt", iso(now_ms()))
        .set("processId", p.id.as_str())
        .set("appPath", p.app_path.as_str())
        .set("page", page_info.clone().unwrap_or(Value::Null))
        .set("health", health["status"].clone())
        .set("uptimeSeconds", uptime.clone().unwrap_or(json!(0)))
        .opt("memory", health.get("memory").cloned())
        .set("consoleErrorCount", errors.len())
        .set("networkFailureCount", failed.len())
        .set("notes", notes.unwrap_or(""))
        .build();

    let info = page_info.clone().unwrap_or(Value::Null);
    let mut report = format!(
        "# Repro Bug Bundle Report\n\n**Generated:** {}\n**Process ID:** `{}`\n**Health Status:** **{}**\n**Active Page:** {} ({})\n\n---\n\n## \u{1F4CA} Diagnostic Summary\n- **Console Errors / Warnings:** {}\n- **Failed HTTP Requests:** {}\n- **Memory RSS:** {} MB (Heap: {} MB)\n- **Active Windows:** {}\n",
        utc_string(now_ms()),
        p.id,
        or(&health["status"], "healthy").to_uppercase(),
        or(&info["url"], "N/A"),
        or(&info["title"], "N/A"),
        errors.len(),
        failed.len(),
        shown_or(&health["memory"]["rssMb"], "0"),
        shown_or(&health["memory"]["heapUsedMb"], "0"),
        health["windows"].as_array().map_or(1, Vec::len),
    );
    if let Some(n) = notes.filter(|n| !n.is_empty()) {
        report.push_str(&format!("\n> **User Notes:** {n}\n"));
    }
    report.push_str("\n\n---\n\n## \u{1F6A8} Top Console Errors\n");
    if errors.is_empty() {
        report.push_str("_No console errors recorded._");
    } else {
        let last = &errors[errors.len().saturating_sub(10)..];
        let items: Vec<String> = last
            .iter()
            .enumerate()
            .map(|(i, e)| {
                format!(
                    "### {}. [{}] {}\n- **Timestamp:** `{}`\n- **Source:** `{}`",
                    i + 1,
                    e.level.to_uppercase(),
                    e.text,
                    e.timestamp,
                    e.source
                )
            })
            .collect();
        report.push_str(&items.join("\n\n"));
    }
    report.push_str("\n\n---\n\n## \u{1F310} Failed Network Requests\n");
    if failed.is_empty() {
        report.push_str("_No failed network requests recorded._");
    } else {
        let last = &failed[failed.len().saturating_sub(10)..];
        let lines: Vec<String> = last
            .iter()
            .map(|r| {
                let status = r["status"]
                    .as_f64()
                    .filter(|s| *s != 0.0)
                    .map_or("FAILED".to_string(), |s| {
                        shown(&crate::runtime::util::num(s))
                    });
                format!(
                    "- **`{} {}`** \u{2014} Status: **{}** ({})",
                    or(&r["method"], "GET"),
                    shown(&r["url"]),
                    status,
                    or(&r["errorText"], "Error")
                )
            })
            .collect();
        report.push_str(&lines.join("\n"));
    }
    // shortcut: no Node.js line in the context section (the binary does not run on Node), add one only if a Node-compatible report is needed
    report.push_str(&format!(
        "\n\n---\n\n## \u{1F5A5}\u{FE0F} System & Electron Context\n- **Platform:** `{} ({})`\n- **PID:** `{}`\n",
        crate::runtime::tools::platform(),
        crate::runtime::tools::arch(),
        p.pid.map_or("unknown".to_string(), |p| p.to_string()),
    ));
    if let Some(v) = main_state
        .as_ref()
        .map(|m| &m["main"]["versions"])
        .filter(|v| v.is_object())
    {
        report.push_str(&format!(
            "- **Electron Version:** `{}`\n- **Chrome Version:** `{}`\n",
            or(&v["electron"], "N/A"),
            or(&v["chrome"], "N/A")
        ));
    }

    let mut files: Vec<(String, Vec<u8>)> = vec![
        ("repro-report.md".into(), report.clone().into_bytes()),
        ("manifest.json".into(), pretty(&manifest).into_bytes()),
        (
            "console-errors.json".into(),
            pretty(
                &serde_json::to_value(&errors[errors.len().saturating_sub(20)..])
                    .unwrap_or_default(),
            )
            .into_bytes(),
        ),
        ("stderr-tail.log".into(), {
            let st = p.st.lock().unwrap();
            st.logs[st.logs.len().saturating_sub(50)..]
                .join("\n")
                .into_bytes()
        }),
    ];
    if !screenshot.is_empty() {
        files.push(("screenshot.png".into(), screenshot));
    }
    if !mhtml.is_empty() {
        files.push(("page.mhtml".into(), mhtml.into_bytes()));
    }
    if !har.is_empty() {
        files.push(("network.har".into(), har.into_bytes()));
    }
    let included: Vec<String> = files.iter().map(|f| f.0.clone()).collect();
    // Mask resolved secrets in the text files (the screenshot is binary and stays as is).
    let secret_values = p.secrets();
    for (name, data) in &mut files {
        if name != "screenshot.png" {
            let text = String::from_utf8_lossy(data).into_owned();
            *data = secrets::redact_str(&text, &secret_values).into_bytes();
        }
    }
    let zip = zip_archive(&files);
    let default_path = std::env::temp_dir()
        .join(format!("repro-bundle-{}-{}.zip", p.id, now_ms()))
        .to_string_lossy()
        .into_owned();
    let out = validate_output_path(
        output_path
            .filter(|s| !s.is_empty())
            .unwrap_or(&default_path),
    )?;
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(&out, zip).map_err(|e| e.to_string())?;
    let path = out.to_string_lossy().into_owned();
    let uri = artifacts::register(&p.id, "other", &out, Some("application/zip"));
    Ok(json!({
        "processId": p.id,
        "path": path,
        "bundleZipPath": path,
        "artifactUri": uri,
        "reportMarkdown": secrets::redact_str(&report, &secret_values),
        "summary": {
            "health": health["status"],
            "consoleErrors": errors.len(),
            "networkFailures": failed.len(),
            "uptimeSeconds": uptime.unwrap_or(json!(0)),
            "includedFiles": included,
        },
    }))
}

/// `${v ?? fallback}` for a JSON number or string.
fn shown_or(v: &Value, fallback: &str) -> String {
    if v.is_null() {
        fallback.to_string()
    } else {
        shown(v)
    }
}

// ---------------------------------------------------------------------------
// ipc_fuzz_and_verify

pub async fn fuzz_ipc(
    p: &Arc<Proc>,
    channels: &[String],
    iterations: Option<i64>,
    timeout_ms: Option<i64>,
    target_id: Option<&str>,
) -> Result<Value> {
    update_targets(p, false, 500).await?;
    pick_page(&p.targets(), &p.id, target_id, "page")?;

    let mut channels: Vec<String> = channels.to_vec();
    if channels.is_empty() {
        channels = match ipc_infer(p, true, None).await {
            Ok(v) => v["channels"]
                .as_object()
                .map(|m| m.keys().cloned().collect())
                .unwrap_or_default(),
            Err(_) => Vec::new(),
        };
    }
    if channels.is_empty() {
        channels = vec!["test-channel".into(), "ping".into()];
    }

    let vectors: [(&str, Value); 6] = [
        ("null_primitive", Value::Null),
        ("empty_string", json!("")),
        (
            "prototype_pollution",
            serde_json::from_str(r#"{"__proto__": {"polluted": true}}"#).unwrap_or_default(),
        ),
        ("path_traversal", json!("../../../../../../etc/passwd")),
        ("oversized_string", json!("A".repeat(15000))),
        (
            "deeply_nested",
            json!({ "a": { "b": { "c": { "d": [1, 2, "leaf"] } } } }),
        ),
    ];
    let count = iterations
        .filter(|n| *n > 0)
        .map_or(vectors.len(), |n| (n as usize).min(vectors.len()));
    let probe_ms = timeout_ms.filter(|n| *n > 0).unwrap_or(2000) as u64;

    let mut unhandled: Vec<Value> = Vec::new();
    let (mut probes, mut crashes) = (0u64, 0u64);
    for channel in &channels {
        for (name, payload) in &vectors[..count] {
            probes += 1;
            let args = Value::Array(vec![payload.clone()]);
            // Both calls run in the main process: the target is the caller's, never the page's.
            let r = with_timeout(
                Box::pin(ipc_invoke(p, channel, &args, target_id)),
                probe_ms,
                "ipc_invoke probe",
            )
            .await;
            if let Err(e) = r
                && ["crash", "disconnect", "destroyed"]
                    .iter()
                    .any(|w| e.message.contains(w))
            {
                unhandled.push(json!({ "channel": channel, "vector": name, "error": e.message }));
            }
            if let Ok(h) = main_proc::process_health(p, target_id).await
                && h["status"] == "crashed"
            {
                crashes += 1;
                unhandled.push(json!({
                    "channel": channel,
                    "vector": name,
                    "error": "Main process crashed or terminated during IPC payload handling",
                }));
                break;
            }
        }
    }

    let mut recommendations = Vec::new();
    if crashes > 0 {
        recommendations.push("Critical: IPC handler crashed the process. Add try/catch and input schema validation with Zod in main process.");
    }
    if !unhandled.is_empty() {
        recommendations.push("Sanitize IPC inputs for prototype pollution and path traversal attacks before processing.");
    }
    if recommendations.is_empty() {
        recommendations.push("All tested IPC channels handled boundary and malformed payloads without process crashes.");
    }
    let (status, score) = if crashes > 0 {
        ("crashed", 0)
    } else if !unhandled.is_empty() {
        ("vulnerable", 40.max(100 - unhandled.len() as i64 * 15))
    } else {
        ("hardened", 100)
    };
    Ok(json!({
        "processId": p.id,
        "channelsTested": channels,
        "totalProbes": probes,
        "crashes": crashes,
        "unhandledExceptions": unhandled,
        "status": status,
        "resilient": crashes == 0 && unhandled.is_empty(),
        "score": score,
        "recommendations": recommendations,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_matches_the_reference_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn zip_has_entries_and_an_end_record() {
        let z = zip_archive(&[
            ("a.txt".into(), b"hello".to_vec()),
            ("b\\c.txt".into(), vec![]),
        ]);
        assert_eq!(&z[..4], b"PK\x03\x04");
        assert!(
            z.windows(9)
                .any(|w| w == b"b/c.txt\x00\x00".get(..9).unwrap_or(b""))
                || z.windows(7).any(|w| w == b"b/c.txt")
        );
        let eocd = &z[z.len() - 22..];
        assert_eq!(&eocd[..4], b"PK\x05\x06");
        assert_eq!(u16::from_le_bytes([eocd[10], eocd[11]]), 2);
    }

    #[test]
    fn utc_string_has_the_javascript_shape() {
        assert_eq!(utc_string(0), "Thu, 01 Jan 1970 00:00:00 GMT");
        assert_eq!(
            utc_string(1_796_378_400_000),
            "Fri, 04 Dec 2026 10:00:00 GMT"
        );
    }
}

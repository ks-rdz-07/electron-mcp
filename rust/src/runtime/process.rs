//! Managed Electron sessions: launch, attach, stop, target lists, CDP
//! connections and console/network monitoring. Port of the matching parts of
//! the Node server's process-manager.ts.

use crate::bail;
use crate::runtime::cdp::{Cdp, EventHandler};
use crate::runtime::paths::assert_app_path_allowed;
use crate::runtime::targets::{
    self, Target, classify_role, is_devtools, parse_debug_port, parse_inspect_port,
};
use crate::runtime::util::{
    ABORTED, Error, Obj, Result, http_json, iso, iso_now, now_ms, random_hex, sleep_ms,
    with_timeout,
};
use regex::Regex;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::Instant;
use tokio::io::AsyncReadExt;
use tokio::sync::{broadcast, watch};

pub const CDP_COMMAND_TIMEOUT_MS: u64 = 20_000;
pub const CDP_CONNECT_TIMEOUT_MS: u64 = 10_000;
pub const CDP_TARGET_LIST_TIMEOUT_MS: u64 = 5_000;
pub const MONITOR_STEP_TIMEOUT_MS: u64 = 15_000;
pub const PROBE_TIMEOUT_MS: u64 = 1_000;
pub const PROBE_CONCURRENCY: usize = 32;
const MAX_LOG_CHUNKS: usize = 2000;
const MAX_CONSOLE: usize = 500;
const MAX_NETWORK: usize = 500;

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ConsoleMessage {
    pub timestamp: String,
    pub target_id: String,
    pub level: String,
    pub text: String,
    pub source: &'static str,
}

#[derive(Default)]
pub struct State {
    pub status: &'static str,
    pub logs: Vec<String>,
    pub console: Vec<ConsoleMessage>,
    pub network: Vec<Value>,
    pub targets: Option<Vec<Target>>,
    pub last_target_update: Option<Instant>,
    pub monitor_clients: HashMap<String, Arc<Cdp>>,
    pub unmonitorable: HashSet<String>,
    pub in_flight: HashSet<String>,
    pub cdp_client: Option<Arc<Cdp>>,
    pub cdp_target_id: Option<String>,
    pub audits: Vec<Value>,
    pub ipc: Vec<Value>,
    /// Secret values resolved from `{{secret:...}}`, masked in later output.
    pub redacted: Vec<String>,
    /// Accessibility refs (`e1`, and the backend id as a string) to backend node ids.
    pub ax_refs: HashMap<String, i64>,
}

pub struct Proc {
    pub id: String,
    pub attached: bool,
    pub name: String,
    pub app_path: String,
    pub start_ms: u64,
    pub pid: Option<u32>,
    pub debug_port: Option<u16>,
    pub inspect_port: Option<u16>,
    pub st: Mutex<State>,
    /// Serializes target-list refreshes (Node shares one in-flight promise).
    targets_lock: tokio::sync::Mutex<()>,
    /// Set by the child's waiter task: `Some(exit code)` once it has exited.
    exit: Option<watch::Receiver<Option<Option<i32>>>>,
}

impl Proc {
    /// Remember a resolved secret so later output masks it.
    pub fn add_secret(&self, secret: &str) {
        let mut st = self.st.lock().unwrap();
        if !secret.is_empty() && !st.redacted.iter().any(|s| s == secret) {
            st.redacted.push(secret.to_string());
        }
    }
    pub fn secrets(&self) -> Vec<String> {
        self.st.lock().unwrap().redacted.clone()
    }
    pub fn status(&self) -> &'static str {
        self.st.lock().unwrap().status
    }
    pub fn targets(&self) -> Vec<Target> {
        self.st.lock().unwrap().targets.clone().unwrap_or_default()
    }
    pub fn console(&self) -> Vec<ConsoleMessage> {
        self.st.lock().unwrap().console.clone()
    }
    fn exited(&self) -> bool {
        self.exit.as_ref().is_some_and(|rx| rx.borrow().is_some())
    }
}

pub fn push_capped<T>(v: &mut Vec<T>, item: T, max: usize) {
    v.push(item);
    if v.len() > max {
        let excess = v.len() - max;
        v.drain(..excess);
    }
}

static PROCS: LazyLock<Mutex<Vec<Arc<Proc>>>> = LazyLock::new(Mutex::default);
static EVENTS: LazyLock<broadcast::Sender<Value>> = LazyLock::new(|| broadcast::channel(256).0);

/// Process events (started, attached, stopped, crashed, targets_changed,
/// console) as the Node server's event bus emits them.
pub fn subscribe() -> broadcast::Receiver<Value> {
    EVENTS.subscribe()
}

fn emit(event: Value) {
    let _ = EVENTS.send(event);
}

#[allow(clippy::too_many_arguments)] // private constructor mirroring the record fields
fn new_proc(
    id: String,
    attached: bool,
    name: String,
    app_path: String,
    pid: Option<u32>,
    debug_port: Option<u16>,
    inspect_port: Option<u16>,
    exit: Option<watch::Receiver<Option<Option<i32>>>>,
) -> Arc<Proc> {
    Arc::new(Proc {
        id,
        attached,
        name,
        app_path,
        start_ms: now_ms(),
        pid,
        debug_port,
        inspect_port,
        st: Mutex::new(State {
            status: "running",
            ..State::default()
        }),
        targets_lock: tokio::sync::Mutex::new(()),
        exit,
    })
}

pub fn all() -> Vec<Arc<Proc>> {
    PROCS.lock().unwrap().clone()
}

pub fn get(id: &str) -> Option<Arc<Proc>> {
    PROCS.lock().unwrap().iter().find(|p| p.id == id).cloned()
}

fn remove(id: &str) {
    PROCS.lock().unwrap().retain(|p| p.id != id);
}

pub fn list_processes() -> Value {
    let rows: Vec<Value> = all()
        .iter()
        .map(|p| {
            let st = p.st.lock().unwrap();
            Obj::new()
                .set("id", p.id.as_str())
                .set("name", p.name.as_str())
                .set("status", st.status)
                .set("attached", p.attached)
                .opt("pid", p.pid)
                .opt("debugPort", p.debug_port)
                .opt("inspectPort", p.inspect_port)
                .set("startTime", iso(p.start_ms))
                .set("appPath", p.app_path.as_str())
                .set("targetCount", st.targets.as_ref().map_or(0, Vec::len))
                .set("consoleCount", st.console.len())
                .set("networkCount", st.network.len())
                .build()
        })
        .collect();
    Value::Array(rows)
}

/// A process by id, or the single running process when `id` is omitted.
pub fn resolve(id: Option<&str>) -> Result<Arc<Proc>> {
    if let Some(id) = id {
        return get(id).ok_or_else(|| format!("Process not found: {id}").into());
    }
    let running: Vec<Arc<Proc>> = all()
        .into_iter()
        .filter(|p| p.status() == "running")
        .collect();
    match running.len() {
        1 => Ok(running[0].clone()),
        0 => {
            bail!("No running Electron process found. Start an app with start_app or attach first.")
        }
        _ => {
            let ids: Vec<&str> = running.iter().map(|p| p.id.as_str()).collect();
            bail!(
                "Multiple running processes found ({}). Please specify processId.",
                ids.join(", ")
            )
        }
    }
}

pub fn require_running(id: Option<&str>) -> Result<Arc<Proc>> {
    let p = resolve(id)?;
    let status = p.status();
    if status != "running" {
        bail!("Process {} is {status}", p.id);
    }
    Ok(p)
}

// ---------------------------------------------------------------------------
// Ports

pub async fn allocate_local_port() -> Result<u16> {
    let l = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|e| e.to_string())?;
    let port = l.local_addr().map_err(|e| e.to_string())?.port();
    if port == 0 {
        bail!("Failed to allocate local port");
    }
    Ok(port)
}

pub async fn wait_for_debug_port(port: u16, timeout_ms: u64) -> Result<()> {
    let started = Instant::now();
    let mut last = String::new();
    while (started.elapsed().as_millis() as u64) < timeout_ms {
        match http_json(port, "/json/version", 5_000).await {
            Ok(_) => return Ok(()),
            Err(e) => last = e.message,
        }
        sleep_ms(250).await;
    }
    bail!("Debug port {port} did not become ready within {timeout_ms}ms: {last}")
}

pub struct Probe {
    pub port: u16,
    pub ok: bool,
    pub version: Option<Value>,
    pub targets: Option<Vec<Target>>,
    pub error: Option<String>,
}

fn as_targets(v: Value) -> Vec<Target> {
    match v {
        Value::Array(a) => a
            .into_iter()
            .filter_map(|t| t.as_object().cloned())
            .collect(),
        _ => Vec::new(),
    }
}

/// `/json/version` then `/json/list`, both under one deadline.
pub async fn probe(port: u16, timeout_ms: u64) -> Probe {
    let fut = async {
        let version = http_json(port, "/json/version", timeout_ms).await?;
        let targets = http_json(port, "/json/list", timeout_ms)
            .await
            .map(as_targets)
            .unwrap_or_default();
        Ok::<_, Error>((version, targets))
    };
    let r = match tokio::time::timeout(std::time::Duration::from_millis(timeout_ms), fut).await {
        Ok(r) => r,
        Err(_) => Err(ABORTED.into()),
    };
    match r {
        Ok((version, targets)) => Probe {
            port,
            ok: true,
            version: Some(version),
            targets: Some(targets),
            error: None,
        },
        Err(e) => Probe {
            port,
            ok: false,
            version: None,
            targets: None,
            error: Some(e.message),
        },
    }
}

pub async fn discover(start: u64, end: u64) -> Vec<Value> {
    let ports: Vec<u16> = (start..=end.min(65535)).map(|p| p as u16).collect();
    let mut found = Vec::new();
    for batch in ports.chunks(PROBE_CONCURRENCY) {
        let probes =
            futures_util::future::join_all(batch.iter().map(|&p| probe(p, PROBE_TIMEOUT_MS))).await;
        for p in probes.into_iter().filter(|p| p.ok) {
            found.push(json!({
                "port": p.port,
                "version": p.version,
                "targetCount": p.targets.map_or(0, |t| t.len()),
            }));
        }
    }
    found
}

// ---------------------------------------------------------------------------
// Electron binary

pub const ELECTRON_INSTALL_HINT: &str = "Electron binary not found. Set ELECTRON_PATH to an electron executable, or install electron in the app (npm install --save-dev electron).";

/// Node module resolution of `electron/package.json`, walking up from `start`.
fn resolve_electron_pkg(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .filter(|d| d.file_name().is_none_or(|n| n != "node_modules"))
        .map(|d| d.join("node_modules").join("electron"))
        .find(|d| d.join("package.json").is_file())
}

fn electron_package_dirs(app_path: Option<&Path>) -> Vec<PathBuf> {
    let mut bases = Vec::new();
    if let Some(app) = app_path {
        bases.push(if app.is_dir() {
            app.to_path_buf()
        } else {
            app.parent().map(Path::to_path_buf).unwrap_or_default()
        });
    }
    // Next to this server: an npm install puts electron beside the package.
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(Path::to_path_buf))
    {
        bases.push(dir);
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    for base in bases {
        if let Some(d) = resolve_electron_pkg(&base)
            && !dirs.contains(&d)
        {
            dirs.push(d);
        }
    }
    dirs
}

fn binary_in_package(dir: &Path) -> Option<PathBuf> {
    let dist = dir.join("dist");
    let mut candidates = Vec::new();
    if let Ok(name) = std::fs::read_to_string(dir.join("path.txt")) {
        candidates.push(dist.join(name.trim()));
    }
    candidates.push(dist.join("electron.exe"));
    candidates.push(
        dist.join("Electron.app")
            .join("Contents")
            .join("MacOS")
            .join("Electron"),
    );
    candidates.push(dist.join("electron"));
    candidates.into_iter().find(|c| c.is_file())
}

pub struct FoundBinary {
    pub path: Option<PathBuf>,
    pub via: Option<String>,
    pub package_dirs: Vec<PathBuf>,
}

/// Locates an Electron binary without downloading anything.
pub fn find_electron_binary(app_path: Option<&Path>) -> FoundBinary {
    if let Ok(env) = std::env::var("ELECTRON_PATH") {
        let env = env.trim();
        if !env.is_empty() && Path::new(env).exists() {
            return FoundBinary {
                path: Some(PathBuf::from(env)),
                via: Some("ELECTRON_PATH".into()),
                package_dirs: Vec::new(),
            };
        }
    }
    let package_dirs = electron_package_dirs(app_path);
    for dir in &package_dirs {
        if let Some(bin) = binary_in_package(dir) {
            return FoundBinary {
                path: Some(bin),
                via: Some(dir.display().to_string()),
                package_dirs: package_dirs.clone(),
            };
        }
    }
    FoundBinary {
        path: None,
        via: None,
        package_dirs,
    }
}

/// doctor's `electronBinary` field.
pub fn resolve_electron_binary() -> Value {
    let found = find_electron_binary(None);
    if let Some(p) = found.path {
        return json!({ "resolved": true, "path": p.display().to_string(), "via": found.via });
    }
    let error = if found.package_dirs.is_empty() {
        "No electron package next to this server. start_app also looks in the app's own node_modules, or set ELECTRON_PATH.".to_string()
    } else {
        let dirs: Vec<String> = found
            .package_dirs
            .iter()
            .map(|d| d.display().to_string())
            .collect();
        format!(
            "electron package at {} has no binary yet; start_app downloads it on first use",
            dirs.join(", ")
        )
    };
    json!({ "resolved": false, "error": error })
}

async fn electron_executable(app_path: &Path) -> Result<PathBuf> {
    let found = find_electron_binary(Some(app_path));
    if let Some(p) = found.path {
        return Ok(p);
    }
    // electron >= 34 downloads its binary lazily; keep that output off stdout, which carries JSON-RPC.
    for dir in &found.package_dirs {
        let installer = dir.join("install.js");
        if !installer.exists() {
            continue;
        }
        eprintln!(
            "[electronjs-desktop-mcp-tool] Electron binary missing in {}; downloading it once...",
            dir.display()
        );
        let status = tokio::process::Command::new("node")
            .arg(&installer)
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::from(std::io::stderr()))
            .stderr(Stdio::from(std::io::stderr()))
            .status();
        let ok = matches!(
            tokio::time::timeout(std::time::Duration::from_secs(600), status).await,
            Ok(Ok(s)) if s.success()
        );
        if let (true, Some(bin)) = (ok, binary_in_package(dir)) {
            return Ok(bin);
        }
    }
    bail!("{ELECTRON_INSTALL_HINT}")
}

// ---------------------------------------------------------------------------
// Start / attach / stop

fn spawn_log_reader(
    proc: Weak<Proc>,
    id: String,
    stream: &'static str,
    mut r: impl tokio::io::AsyncRead + Unpin + Send + 'static,
) {
    tokio::spawn(async move {
        let mut buf = vec![0u8; 8192];
        while let Ok(n) = r.read(&mut buf).await {
            if n == 0 {
                break;
            }
            let text = String::from_utf8_lossy(&buf[..n]).to_string();
            eprintln!(
                "[electronjs-desktop-mcp-tool] [{id}:{stream}] {}",
                text.trim_end()
            );
            if let Some(p) = proc.upgrade() {
                push_capped(&mut p.st.lock().unwrap().logs, text, MAX_LOG_CHUNKS);
            }
        }
    });
}

pub async fn start_app(
    app_path: &str,
    debug_port: Option<u16>,
    extra_args: &[String],
    inspect_main: bool,
) -> Result<Arc<Proc>> {
    let resolved = assert_app_path_allowed(app_path)?;
    if !resolved.exists() {
        bail!("App path does not exist: {}", resolved.display());
    }
    let id = format!("electron-{}-{}", now_ms(), random_hex(3));
    let port = match debug_port {
        Some(p) => p,
        None => allocate_local_port().await?,
    };

    let mut args = vec![
        format!("--remote-debugging-port={port}"),
        "--enable-logging".into(),
        "--disable-gpu".into(),
    ];
    let env = |k: &str| std::env::var(k).ok();
    if env("ELECTRON_MCP_NO_SANDBOX").as_deref() == Some("1")
        || env("CI").as_deref() == Some("true")
        || env("DISPLAY").is_none_or(|d| d.is_empty())
    {
        args.push("--no-sandbox".into());
    }
    let inspect_port = if inspect_main {
        let p = allocate_local_port().await?;
        args.push(format!("--inspect={p}"));
        Some(p)
    } else {
        None
    };
    args.extend(extra_args.iter().cloned());
    args.push(resolved.display().to_string());

    let electron = electron_executable(&resolved).await?;
    eprintln!(
        "[electronjs-desktop-mcp-tool] Starting {} via {} on port {port}{}",
        resolved.display(),
        electron.display(),
        inspect_port
            .map(|p| format!(" (inspect={p})"))
            .unwrap_or_default()
    );

    let mut cmd = tokio::process::Command::new(&electron);
    // Keep the server's ELECTRON_MCP_* variables (secrets, settings) out of the
    // app: evaluate_main and friends run code in its main process.
    for (name, _) in std::env::vars_os() {
        if name
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("ELECTRON_MCP_")
        {
            cmd.env_remove(&name);
        }
    }
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("ELECTRON_ENABLE_LOGGING", "1")
        // Prevent Windows console QuickEdit freezes when launched from a terminal.
        .env("ELECTRON_NO_ATTACH_CONSOLE", "1");
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("spawn {}: {e}", electron.display()))?;

    let (exit_tx, mut exit_rx) = watch::channel(None);
    let name = resolved
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let proc = new_proc(
        id.clone(),
        false,
        name,
        resolved.display().to_string(),
        child.id(),
        Some(port),
        inspect_port,
        Some(exit_rx.clone()),
    );
    if let Some(out) = child.stdout.take() {
        spawn_log_reader(Arc::downgrade(&proc), id.clone(), "stdout", out);
    }
    if let Some(err) = child.stderr.take() {
        spawn_log_reader(Arc::downgrade(&proc), id.clone(), "stderr", err);
    }
    let weak = Arc::downgrade(&proc);
    let wid = id.clone();
    tokio::spawn(async move {
        let code = child.wait().await.ok().and_then(|s| s.code());
        let _ = exit_tx.send(Some(code));
        if let Some(p) = weak.upgrade() {
            p.st.lock().unwrap().status = if code == Some(0) {
                "stopped"
            } else {
                "crashed"
            };
        }
        let code_text = code.map_or("null".to_string(), |c| c.to_string());
        eprintln!("[electronjs-desktop-mcp-tool] [{wid}] Process exited with code {code_text}");
        emit(json!({
            "type": if code == Some(0) { "process_stopped" } else { "process_crashed" },
            "processId": wid,
            "detail": format!("exit code {code_text}"),
        }));
        forget(&wid);
    });
    PROCS.lock().unwrap().push(proc.clone());

    // Fail fast if Electron exits before the debug port opens.
    let early_exit = {
        let proc = proc.clone();
        async move {
            let code = loop {
                if let Some(code) = *exit_rx.borrow() {
                    break code;
                }
                if exit_rx.changed().await.is_err() {
                    break None;
                }
            };
            let logs = proc.st.lock().unwrap().logs.clone();
            let tail = logs[logs.len().saturating_sub(20)..].concat();
            let code = code.map_or("null".to_string(), |c| c.to_string());
            let out = if tail.is_empty() {
                String::new()
            } else {
                format!("\n--- output ---\n{tail}")
            };
            Error::from(format!(
                "Electron exited early with code {code} before debug port {port} was ready.{out}"
            ))
        }
    };
    tokio::pin!(early_exit);

    let ready = async {
        wait_for_debug_port(port, 20_000).await?;
        if let Some(ip) = inspect_port
            && let Err(e) = wait_for_debug_port(ip, 5000).await
        {
            eprintln!(
                "[electronjs-desktop-mcp-tool:warn] [{id}] inspect port {ip} not ready yet: {e}"
            );
        }
        update_targets(&proc, false, 500).await?;
        ensure_monitoring(&proc, None).await;
        Ok::<_, Error>(())
    };
    let result = tokio::select! {
        r = ready => r,
        e = &mut early_exit => Err(e),
    };
    if let Err(err) = result {
        if proc.exited() || proc.status() != "running" {
            remove(&id);
            return Err(err);
        }
        eprintln!(
            "[electronjs-desktop-mcp-tool:warn] [{id}] App started but CDP is not ready yet: {err}"
        );
    }
    emit(json!({ "type": "process_started", "processId": id }));
    Ok(proc)
}

pub async fn attach(debug_port: u16, name: Option<&str>) -> Result<Arc<Proc>> {
    if let Some(existing) = all()
        .into_iter()
        .find(|p| p.debug_port == Some(debug_port) && p.status() == "running")
    {
        return Ok(existing);
    }
    wait_for_debug_port(debug_port, 5000).await?;
    let pr = probe(debug_port, PROBE_TIMEOUT_MS).await;
    if !pr.ok {
        bail!(
            "Nothing listening on debug port {debug_port}: {}",
            pr.error.unwrap_or_default()
        );
    }
    let id = format!("attached-{debug_port}-{}", now_ms());
    let proc = new_proc(
        id.clone(),
        true,
        name.map_or(format!("attached:{debug_port}"), String::from),
        format!("attach://127.0.0.1:{debug_port}"),
        None,
        Some(debug_port),
        None,
        None,
    );
    {
        let mut st = proc.st.lock().unwrap();
        st.targets = Some(pr.targets.unwrap_or_default());
        st.last_target_update = Some(Instant::now());
    }
    PROCS.lock().unwrap().push(proc.clone());
    ensure_monitoring(&proc, None).await;
    emit(json!({ "type": "process_attached", "processId": id }));
    Ok(proc)
}

fn close_all_clients(p: &Proc) {
    let mut st = p.st.lock().unwrap();
    if let Some(c) = st.cdp_client.take() {
        c.close();
    }
    st.cdp_target_id = None;
    for (_, c) in st.monitor_clients.drain() {
        c.close();
    }
}

/// Drop a stopped or crashed session so lists don't accumulate it.
fn forget(id: &str) {
    if let Some(p) = get(id) {
        close_all_clients(&p);
    }
    remove(id);
}

async fn run_quiet(cmd: &str, args: &[&str]) -> bool {
    tokio::process::Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .is_ok_and(|s| s.success())
}

pub async fn stop(id: &str) -> bool {
    let Some(p) = get(id) else {
        // Already removed by exit cleanup: treat as stopped.
        return true;
    };
    close_all_clients(&p);
    if p.attached {
        p.st.lock().unwrap().status = "stopped";
        emit(json!({ "type": "process_stopped", "processId": id, "detail": "detached" }));
        remove(id);
        return true;
    }
    if p.status() == "running"
        && let Some(pid) = p.pid
    {
        let pid = pid.to_string();
        if cfg!(windows) {
            if !run_quiet("taskkill", &["/PID", &pid, "/T", "/F"]).await {
                eprintln!("[electronjs-desktop-mcp-tool:warn] taskkill failed for pid {pid}");
            }
        } else {
            run_quiet("kill", &["-TERM", &pid]).await;
            sleep_ms(500).await;
            if !p.exited() {
                run_quiet("kill", &["-KILL", &pid]).await;
            }
        }
    }
    p.st.lock().unwrap().status = "stopped";
    emit(json!({ "type": "process_stopped", "processId": id }));
    remove(id);
    true
}

// ---------------------------------------------------------------------------
// Targets and CDP connections

pub async fn update_targets(p: &Arc<Proc>, force: bool, ttl_ms: u128) -> Result<Vec<Target>> {
    let Some(port) = p.debug_port else {
        bail!("No debug port available for this Electron process");
    };
    let fresh = |p: &Proc| {
        let st = p.st.lock().unwrap();
        match (&st.targets, st.last_target_update) {
            (Some(t), Some(at)) if !force && at.elapsed().as_millis() < ttl_ms => Some(t.clone()),
            _ => None,
        }
    };
    if let Some(t) = fresh(p) {
        return Ok(t);
    }
    let _guard = p.targets_lock.lock().await;
    // Another caller may have refreshed while we waited.
    if let Some(t) = fresh(p) {
        return Ok(t);
    }
    let list = http_json(port, "/json/list", CDP_TARGET_LIST_TIMEOUT_MS)
        .await
        .map_err(|e| match e.message.strip_prefix("HTTP ") {
            Some(code) => Error::from(format!("Failed to get targets: {}", status_text(code))),
            None => e,
        })?;
    let mut targets: Vec<Target> = as_targets(list)
        .into_iter()
        .map(|mut t| {
            if !t.contains_key("port") {
                t.insert("port".into(), port.into());
            }
            t
        })
        .collect();

    // Merge main-process node targets from the separate --inspect endpoint.
    let mut inspect: Vec<Target> = Vec::new();
    if let Some(ip) = p.inspect_port {
        match http_json(ip, "/json/list", CDP_TARGET_LIST_TIMEOUT_MS).await {
            Ok(v) => {
                inspect = as_targets(v)
                    .into_iter()
                    .map(|mut t| {
                        if targets::ty(&t).is_empty() {
                            t.insert("type".into(), "node".into());
                        }
                        t.insert("port".into(), ip.into());
                        t
                    })
                    .collect()
            }
            Err(e) => eprintln!(
                "[electronjs-desktop-mcp-tool:warn] [{}] Could not list inspect targets on {ip}: {e}",
                p.id
            ),
        }
        if inspect.is_empty() {
            inspect = p
                .targets()
                .into_iter()
                .filter(|t| targets::ty(t) == "node" || targets::port(t) == Some(ip))
                .collect();
        }
    }
    let seen: HashSet<String> = targets.iter().map(|t| targets::id(t).to_string()).collect();
    targets.extend(
        inspect
            .into_iter()
            .filter(|t| !seen.contains(targets::id(t))),
    );

    let changed = {
        let mut st = p.st.lock().unwrap();
        let ids = |ts: &[Target]| {
            ts.iter()
                .map(|t| targets::id(t).to_string())
                .collect::<Vec<_>>()
                .join(",")
        };
        let prev = st.targets.as_deref().map(ids).unwrap_or_default();
        let next = ids(&targets);
        st.targets = Some(targets.clone());
        st.last_target_update = Some(Instant::now());
        prev != next
    };
    if changed {
        emit(json!({ "type": "targets_changed", "processId": p.id, "targetCount": targets.len() }));
    }
    Ok(targets)
}

fn status_text(code: &str) -> &'static str {
    match code {
        "404" => "Not Found",
        "500" => "Internal Server Error",
        _ => "",
    }
}

fn ws_for(p: &Proc, target: &Target) -> String {
    match targets::ws_url(target) {
        Some(u) => u.to_string(),
        None => {
            let port = targets::port(target).or(p.debug_port).unwrap_or(0);
            format!(
                "ws://127.0.0.1:{port}/devtools/page/{}",
                targets::id(target)
            )
        }
    }
}

/// Connect under a deadline. `tokio::time::timeout` drops the pending
/// connection, so a late handshake cannot leak a socket.
async fn connect_with_timeout(
    url: &str,
    on_event: Option<EventHandler>,
    ms: u64,
    label: &str,
) -> Result<Arc<Cdp>> {
    with_timeout(Cdp::connect(url, on_event), ms, label)
        .await
        .map(Arc::new)
}

fn console_text(args: &Value) -> String {
    args.as_array()
        .map(|a| {
            a.iter()
                .map(|x| match x.get("value") {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Null) => "null".into(),
                    Some(v) => js_string(v),
                    None => x
                        .get("description")
                        .and_then(Value::as_str)
                        .filter(|d| !d.is_empty())
                        .or(x.get("type").and_then(Value::as_str))
                        .unwrap_or("")
                        .to_string(),
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default()
}

/// `String(value)` for a returnByValue primitive or object.
pub fn js_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Object(_) => "[object Object]".into(),
        Value::Array(a) => a
            .iter()
            .map(|x| {
                if x.is_null() {
                    String::new()
                } else {
                    js_string(x)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        other => other.to_string(),
    }
}

fn monitor_handler(proc: Weak<Proc>, target_id: String) -> EventHandler {
    Box::new(move |method, params| {
        let Some(p) = proc.upgrade() else { return };
        let console = |level: String, text: String, source: &'static str| {
            push_capped(
                &mut p.st.lock().unwrap().console,
                ConsoleMessage {
                    timestamp: iso_now(),
                    target_id: target_id.clone(),
                    level: level.clone(),
                    text: text.clone(),
                    source,
                },
                MAX_CONSOLE,
            );
            emit(
                json!({ "type": "console", "processId": p.id, "targetId": target_id, "level": level, "text": text }),
            );
        };
        let s = |v: &Value| v.as_str().map(String::from);
        match method {
            "Runtime.consoleAPICalled" => console(
                s(&params["type"]).unwrap_or_else(|| "log".into()),
                console_text(&params["args"]),
                "console",
            ),
            "Runtime.exceptionThrown" => {
                let d = &params["exceptionDetails"];
                let text = s(&d["exception"]["description"])
                    .filter(|t| !t.is_empty())
                    .or(s(&d["text"]).filter(|t| !t.is_empty()))
                    .unwrap_or_else(|| "exception".into());
                console("error".into(), text, "exception");
            }
            "Log.entryAdded" => console(
                s(&params["entry"]["level"]).unwrap_or_else(|| "log".into()),
                s(&params["entry"]["text"]).unwrap_or_default(),
                "log",
            ),
            "Network.requestWillBeSent"
            | "Network.responseReceived"
            | "Network.loadingFailed"
            | "Network.loadingFinished" => {
                let Some(request_id) = s(&params["requestId"]) else {
                    return;
                };
                let base = Obj::new()
                    .set("timestamp", iso_now())
                    .set("targetId", target_id.as_str())
                    .set("requestId", request_id);
                let entry = match method {
                    "Network.requestWillBeSent" => base
                        .opt("method", s(&params["request"]["method"]))
                        .opt("url", s(&params["request"]["url"]))
                        .opt("type", s(&params["type"]))
                        .set("event", "request"),
                    "Network.responseReceived" => base
                        .opt("url", s(&params["response"]["url"]))
                        .opt("status", params["response"].get("status").cloned())
                        .opt("mimeType", s(&params["response"]["mimeType"]))
                        .opt("type", s(&params["type"]))
                        .set("event", "response"),
                    "Network.loadingFailed" => base
                        .opt("type", s(&params["type"]))
                        .set("event", "failed")
                        .opt("errorText", s(&params["errorText"])),
                    _ => base
                        .opt("type", s(&params["type"]))
                        .set("event", "finished"),
                };
                push_capped(
                    &mut p.st.lock().unwrap().network,
                    entry.build(),
                    MAX_NETWORK,
                );
            }
            "Audits.issueAdded" => {
                let issue = &params["issue"];
                let Some(code) = issue["code"].as_str().filter(|c| !c.is_empty()) else {
                    return;
                };
                let entry = Obj::new()
                    .set("timestamp", iso_now())
                    .set("targetId", target_id.as_str())
                    .set("code", code)
                    .opt("details", issue.get("details").cloned())
                    .build();
                push_capped(&mut p.st.lock().unwrap().audits, entry, MAX_CONSOLE);
            }
            _ => {}
        }
    })
}

/// Attach console/network monitoring to every page target (or one target).
pub async fn ensure_monitoring(p: &Arc<Proc>, target_id: Option<&str>) {
    if p.status() != "running" || p.debug_port.is_none() {
        return;
    }
    if update_targets(p, false, 500).await.is_err() {
        return;
    }
    let candidates: Vec<Target> = p
        .targets()
        .into_iter()
        .filter(|t| match target_id {
            Some(want) => targets::id(t) == want,
            None => {
                (targets::ty(t) == "page" || targets::ws_url(t).is_some())
                    && targets::ty(t) != "browser"
                    && targets::ty(t) != "node"
                    && !is_devtools(t)
            }
        })
        .collect();

    for target in candidates {
        let tid = targets::id(&target).to_string();
        {
            let mut st = p.st.lock().unwrap();
            if st.monitor_clients.contains_key(&tid)
                || st.unmonitorable.contains(&tid)
                || st.in_flight.contains(&tid)
            {
                continue;
            }
            if targets::ws_url(&target).is_none() {
                continue;
            }
            st.in_flight.insert(tid.clone());
        }
        let result =
            async {
                let client = connect_with_timeout(
                    &ws_for(p, &target),
                    Some(monitor_handler(Arc::downgrade(p), tid.clone())),
                    MONITOR_STEP_TIMEOUT_MS,
                    &format!("CDP connect to target {tid}"),
                )
                .await?;
                let step = |m: &'static str| {
                    let c = client.clone();
                    let label = format!("{m} on target {tid}");
                    async move {
                        with_timeout(c.send(m, json!({})), MONITOR_STEP_TIMEOUT_MS, &label).await
                    }
                };
                if let Err(e) = step("Runtime.enable").await {
                    client.close();
                    return Err(e);
                }
                for m in [
                    "Log.enable",
                    "Network.enable",
                    "Audits.enable",
                    "Page.enable",
                ] {
                    let _ = step(m).await; // optional domains
                }
                Ok::<_, Error>(client)
            }
            .await;
        let mut st = p.st.lock().unwrap();
        st.in_flight.remove(&tid);
        match result {
            Ok(client) => {
                st.monitor_clients.insert(tid.clone(), client.clone());
                if st.cdp_client.is_none() {
                    st.cdp_client = Some(client);
                    st.cdp_target_id = Some(tid);
                }
            }
            Err(e) => {
                st.unmonitorable.insert(tid.clone());
                eprintln!(
                    "[electronjs-desktop-mcp-tool:warn] [{}] Could not monitor target {tid}: {e}",
                    p.id
                );
            }
        }
    }
}

pub async fn connect_target(p: &Arc<Proc>, target_id: &str) -> Result<Arc<Cdp>> {
    if p.debug_port.is_none() {
        bail!("No debug port available for this Electron process");
    }
    let stale = {
        let st = p.st.lock().unwrap();
        st.targets.is_none()
            || st
                .last_target_update
                .is_none_or(|t| t.elapsed().as_millis() > 5000)
    };
    if stale {
        update_targets(p, false, 500).await?;
    }
    let Some(target) = p
        .targets()
        .into_iter()
        .find(|t| targets::id(t) == target_id)
    else {
        bail!("Target {target_id} not found");
    };
    {
        let mut st = p.st.lock().unwrap();
        if let Some(m) = st.monitor_clients.get(target_id).cloned() {
            st.cdp_client = Some(m.clone());
            st.cdp_target_id = Some(target_id.to_string());
            return Ok(m);
        }
        if let (Some(c), Some(t)) = (&st.cdp_client, &st.cdp_target_id)
            && t == target_id
        {
            return Ok(c.clone());
        }
        if let Some(t) = st.cdp_target_id.clone()
            && !st.monitor_clients.contains_key(&t)
            && let Some(c) = st.cdp_client.take()
        {
            c.close();
        }
    }
    let client = connect_with_timeout(
        &ws_for(p, &target),
        None,
        CDP_CONNECT_TIMEOUT_MS,
        &format!("CDP connect to target {target_id}"),
    )
    .await?;
    let mut st = p.st.lock().unwrap();
    st.cdp_client = Some(client.clone());
    st.cdp_target_id = Some(target_id.to_string());
    Ok(client)
}

static RE_TRANSPORT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)ECONNRESET|ECONNREFUSED|ENOTFOUND|EPIPE|socket|WebSocket|disconnected|connection closed|not open|TIMEDOUT|timed out|ETIMEDOUT").unwrap()
});

pub fn is_transport_error(e: &Error) -> bool {
    RE_TRANSPORT.is_match(&e.message)
}

/// Drop a possibly-wedged client for `target_id` so the next call reconnects.
pub fn invalidate(p: &Proc, target_id: &str) {
    let mut st = p.st.lock().unwrap();
    if let Some(m) = st.monitor_clients.remove(target_id) {
        m.close();
    }
    if st.cdp_target_id.as_deref() == Some(target_id) {
        if let Some(c) = st.cdp_client.take() {
            c.close();
        }
        st.cdp_target_id = None;
    }
}

/// One CDP command with a deadline, and one reconnect on a transport error.
pub async fn execute(
    p: &Arc<Proc>,
    target_id: &str,
    method: &str,
    params: Value,
    timeout_ms: u64,
) -> Result<Value> {
    let client = connect_target(p, target_id).await?;
    let label = format!("CDP {method}");
    match with_timeout(client.send(method, params.clone()), timeout_ms, &label).await {
        Ok(v) => Ok(v),
        Err(e) if !is_transport_error(&e) => Err(e),
        Err(e) => {
            eprintln!(
                "[electronjs-desktop-mcp-tool:warn] [{}] CDP {method} failed, reconnecting: {e}",
                p.id
            );
            invalidate(p, target_id);
            let retry = connect_target(p, target_id).await?;
            let r = with_timeout(
                retry.send(method, params),
                timeout_ms,
                &format!("CDP {method} (retry)"),
            )
            .await;
            if let Err(e) = &r
                && is_transport_error(e)
            {
                invalidate(p, target_id);
            }
            r
        }
    }
}

pub async fn cdp(p: &Arc<Proc>, target_id: &str, method: &str, params: Value) -> Result<Value> {
    execute(p, target_id, method, params, CDP_COMMAND_TIMEOUT_MS).await
}

// ---------------------------------------------------------------------------
// Discovery of running apps

static RE_ELECTRON_CMD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[\\/\s])electron(?:\.exe)?(?:\s|$)|Electron\.app|\belectron\b").unwrap()
});
static RE_HELPER_PROC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)--type=|zygote|gpu-process|utility").unwrap());

async fn output(cmd: &str, args: &[&str]) -> Option<String> {
    let out = tokio::process::Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .await
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).to_string())
}

async fn list_os_processes() -> Vec<(u32, String)> {
    if cfg!(windows) {
        let query = |filter: &str| {
            format!(
                "Get-CimInstance Win32_Process{filter} | Select-Object ProcessId,CommandLine | ConvertTo-Json -Compress"
            )
        };
        let parse = |s: Option<String>| -> Vec<Value> {
            match s.and_then(|s| {
                serde_json::from_str::<Value>(if s.trim().is_empty() { "[]" } else { &s }).ok()
            }) {
                Some(Value::Array(a)) => a,
                Some(v @ Value::Object(_)) => vec![v],
                _ => Vec::new(),
            }
        };
        let filtered =
            query(" -Filter \"Name LIKE '%electron%' OR CommandLine LIKE '%electron%'\"");
        let mut rows =
            parse(output("powershell.exe", &["-NoProfile", "-Command", &filtered]).await);
        if rows
            .first()
            .is_none_or(|r| r["ProcessId"].as_u64().is_none())
        {
            rows = parse(output("powershell.exe", &["-NoProfile", "-Command", &query("")]).await);
        }
        return rows
            .iter()
            .filter_map(|r| {
                let pid = r["ProcessId"].as_u64().filter(|&p| p > 0)?;
                let cmd = r["CommandLine"].as_str().filter(|c| !c.is_empty())?;
                Some((pid as u32, cmd.to_string()))
            })
            .collect();
    }
    let args: &[&str] = if cfg!(target_os = "macos") {
        &["-ax", "-o", "pid=,command="]
    } else {
        &["-eo", "pid=,args="]
    };
    output("ps", args)
        .await
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let (pid, cmd) = line.trim().split_once(char::is_whitespace)?;
            Some((pid.parse().ok()?, cmd.trim_start().to_string()))
        })
        .collect()
}

pub async fn find_running_apps() -> Vec<Value> {
    let mut found: Vec<(u32, Value)> = Vec::new();
    for (pid, cmd) in list_os_processes().await {
        if !RE_ELECTRON_CMD.is_match(&cmd) {
            continue;
        }
        let debug_port = parse_debug_port(&cmd);
        if RE_HELPER_PROC.is_match(&cmd) && debug_port.is_none() {
            continue;
        }
        let command = if cmd.chars().count() > 400 {
            format!("{}…", cmd.chars().take(400).collect::<String>())
        } else {
            cmd.clone()
        };
        let row = Obj::new()
            .set("pid", pid)
            .set("command", command)
            .opt("debugPort", debug_port)
            .opt("inspectPort", parse_inspect_port(&cmd))
            .set("likelyElectron", true)
            .build();
        found.retain(|(p, _)| *p != pid);
        found.push((pid, row));
    }
    found.sort_by_key(|(p, _)| *p);
    found.into_iter().map(|(_, v)| v).collect()
}

async fn resolve_debug_port_for_pid(pid: u32) -> Result<u16> {
    let apps = find_running_apps().await;
    if let Some(port) = apps
        .iter()
        .find(|a| a["pid"] == pid)
        .and_then(|a| a["debugPort"].as_u64())
    {
        return Ok(port as u16);
    }
    if !cfg!(windows)
        && let Ok(raw) = std::fs::read_to_string(format!("/proc/{pid}/cmdline"))
        && let Some(port) = parse_debug_port(raw.replace('\0', " ").trim())
    {
        return Ok(port);
    }
    if cfg!(target_os = "linux")
        && let Some(out) = output(
            "bash",
            &[
                "-lc",
                &format!("ss -ltnp 2>/dev/null | grep -E 'pid={pid},' || true"),
            ],
        )
        .await
    {
        let re = Regex::new(r":(\d+)\s").unwrap();
        let mut ports: Vec<u16> = re
            .captures_iter(&out)
            .filter_map(|c| c[1].parse().ok())
            .filter(|&p| p >= 1024)
            .collect();
        ports.dedup();
        for port in ports {
            if probe(port, PROBE_TIMEOUT_MS).await.ok {
                return Ok(port);
            }
        }
    }
    bail!(
        "Could not resolve a Chrome DevTools port for pid {pid}. Start the app with --remote-debugging-port=PORT, or use discover_apps / find_apps."
    )
}

pub async fn attach_by_pid(pid: u32, name: Option<&str>) -> Result<Arc<Proc>> {
    let port = resolve_debug_port_for_pid(pid).await?;
    attach(
        port,
        Some(name.map_or(format!("pid:{pid}"), String::from).as_str()),
    )
    .await
}

// ---------------------------------------------------------------------------
// diagnose

pub async fn diagnose(id: Option<&str>) -> Result<Value> {
    let procs = match id {
        Some(id) => vec![get(id).ok_or_else(|| Error::from(format!("Process not found: {id}")))?],
        None => all(),
    };
    let mut reports = Vec::new();
    for p in procs {
        let (mut port_ok, mut port_error) = (false, None);
        if let Some(port) = p.debug_port {
            let pr = probe(port, PROBE_TIMEOUT_MS).await;
            port_ok = pr.ok;
            port_error = pr.error;
            if let (true, Some(t)) = (pr.ok, pr.targets) {
                let mut st = p.st.lock().unwrap();
                st.targets = Some(t);
                st.last_target_update = Some(Instant::now());
            }
        }
        let st = p.st.lock().unwrap();
        let ts = st.targets.clone().unwrap_or_default();
        let mut by_role = serde_json::Map::new();
        for r in ["page", "worker", "browser", "other"] {
            by_role.insert(r.into(), 0.into());
        }
        for t in &ts {
            let r = classify_role(targets::ty(t));
            by_role[r] = (by_role[r].as_u64().unwrap_or(0) + 1).into();
        }
        let errors: Vec<&ConsoleMessage> = st
            .console
            .iter()
            .filter(|m| m.level == "error" || m.level == "assert")
            .collect();
        let recent: Vec<&ConsoleMessage> = errors[errors.len().saturating_sub(5)..].to_vec();
        let pages = by_role["page"].as_u64().unwrap_or(0);
        let hints: Vec<&str> = [
            (!port_ok && st.status == "running").then_some(
                "Debug port is not reachable — app may have exited or remote debugging is off",
            ),
            (pages == 0 && port_ok).then_some("No page targets yet — window may still be loading"),
            (!recent.is_empty())
                .then_some("Recent console/exceptions present — inspect with get_console_messages"),
        ]
        .into_iter()
        .flatten()
        .collect();
        reports.push(
            Obj::new()
                .set("id", p.id.as_str())
                .set("name", p.name.as_str())
                .set("status", st.status)
                .set("attached", p.attached)
                .opt("pid", p.pid)
                .opt("debugPort", p.debug_port)
                .set("debugPortReachable", port_ok)
                .opt("debugPortError", port_error)
                .set("appPath", p.app_path.as_str())
                .set("targetSummary", Value::Object(by_role))
                .set(
                    "targets",
                    ts.iter()
                        .map(|t| {
                            json!({
                                "id": targets::id(t),
                                "type": targets::ty(t),
                                "role": classify_role(targets::ty(t)),
                                "title": t.get("title"),
                                "url": t.get("url"),
                                "debuggable": targets::ws_url(t).is_some(),
                            })
                        })
                        .collect::<Vec<_>>(),
                )
                .set("logChunks", st.logs.len())
                .set("consoleMessages", st.console.len())
                .set("networkEntries", st.network.len())
                .set(
                    "recentConsoleErrors",
                    serde_json::to_value(recent).unwrap_or_default(),
                )
                .set(
                    "monitoringTargets",
                    st.monitor_clients.keys().cloned().collect::<Vec<_>>(),
                )
                .set("hints", hints)
                .build(),
        );
    }
    Ok(json!({ "processes": reports, "discovered": discover(9222, 9235).await }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_capped_keeps_the_newest() {
        let mut v = Vec::new();
        for i in 0..10 {
            push_capped(&mut v, i, 3);
        }
        assert_eq!(v, vec![7, 8, 9]);
        let mut one = vec![1];
        push_capped(&mut one, 2, 1);
        assert_eq!(one, vec![2]);
    }

    #[test]
    fn console_text_joins_like_node() {
        let args = json!([
            {"type": "string", "value": "hi"},
            {"type": "number", "value": 3},
            {"type": "object", "description": "Object"},
            {"type": "undefined"},
            {"type": "boolean", "value": true}
        ]);
        assert_eq!(console_text(&args), "hi 3 Object undefined true");
    }

    #[tokio::test]
    async fn allocate_local_port_is_bindable() {
        let port = allocate_local_port().await.unwrap();
        assert!(port > 0);
        tokio::net::TcpListener::bind(("127.0.0.1", port))
            .await
            .unwrap();
    }

    #[test]
    fn resolve_without_processes() {
        assert_eq!(
            resolve(Some("nope")).err().unwrap().message,
            "Process not found: nope"
        );
    }
}

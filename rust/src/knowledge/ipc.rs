//! `electron_scaffold_ipc_channel`, `electron_generate_preload_bridge`,
//! `electron_audit_ipc_security`, `electron_generate_window_manager` and
//! `electron_explain_process_model`.

use super::ELECTRON_STABLE;
use super::js::{self, Args, cap};
use super::static_analysis::{exposes_raw_ipc_renderer, has_unsafe_open_external, strip_comments};
use serde_json::Value;

fn pick<'a>(cond: bool, yes: &'a str, no: &'a str) -> &'a str {
    if cond { yes } else { no }
}

pub fn scaffold_ipc_channel(input: Args) -> String {
    let channel = input.str("channelName").unwrap_or("");
    let direction = input.str("direction").unwrap_or("");
    let description = input.str("description").unwrap_or("");
    let ns = input.str_or("apiNamespace", "api");
    let camel = js::re("-([a-z])", "")
        .replace_all(channel, |c: &regex::Captures| c[1].to_uppercase())
        .into_owned();
    let pascal = cap(&camel);
    let ns_type = cap(ns);
    // Newlines would break out of the generated `// ...` line comments.
    let desc_comment = js::one_line(description);
    let arg_type = input.str_or("args", "void");
    let ret_type = input.str_or("returnType", "void");
    let has_args = arg_type != "void";
    let has_return = ret_type != "void";
    let sends = direction == "renderer-to-main" || direction == "bidirectional";
    let listens = direction == "main-to-renderer" || direction == "bidirectional";

    let args_param = if has_args {
        format!("args: {arg_type}")
    } else {
        String::new()
    };
    let data_param = if has_args {
        format!("data: {arg_type}")
    } else {
        String::new()
    };
    let event_args = if has_args {
        format!(", args: {arg_type}")
    } else {
        String::new()
    };
    let pass_args = pick(has_args, ", args", "");

    let mut sections: Vec<String> = vec![
        format!("# IPC Channel: {channel}\n"),
        format!("> {description}\n"),
    ];

    if sends {
        let handler = if has_return {
            format!(
                r#"// main/ipc/{channel}.ts
import {{ ipcMain }} from "electron";

export function register{pascal}Handler(): void {{
  ipcMain.handle("{channel}", async (_event{event_args}): Promise<{ret_type}> => {{
    // TODO: Implement handler logic
    // {desc_comment}
    throw new Error("Not implemented");
  }});
}}"#
            )
        } else {
            format!(
                r#"// main/ipc/{channel}.ts
import {{ ipcMain }} from "electron";

export function register{pascal}Handler(): void {{
  ipcMain.on("{channel}", (_event{event_args}) => {{
    // TODO: Implement handler logic
    // {desc_comment}
  }});
}}"#
            )
        };
        sections.push(format!(
            "## Main Process Handler\n\n```typescript\n{handler}\n```"
        ));
        sections.push(format!("Register in your main process entry point:\n\n```typescript\nimport {{ register{pascal}Handler }} from \"./ipc/{channel}.js\";\n\nregister{pascal}Handler();\n```"));
    }

    // Collect the exposed methods first so a listener-only bridge gets no
    // stray leading comma.
    let mut preload_methods: Vec<String> = Vec::new();
    if sends {
        preload_methods.push(if has_return {
            format!("{camel}: ({args_param}): Promise<{ret_type}> => ipcRenderer.invoke(\"{channel}\"{pass_args})")
        } else {
            format!("{camel}: ({args_param}): void => ipcRenderer.send(\"{channel}\"{pass_args})")
        });
    }
    if listens {
        let data_arg = if has_args {
            format!(", data: {arg_type}")
        } else {
            String::new()
        };
        let data = pick(has_args, "data", "");
        preload_methods.push(format!(
            r#"on{pascal}: (callback: ({data_param}) => void): (() => void) => {{
      const handler = (_event: Electron.IpcRendererEvent{data_arg}) => callback({data});
      ipcRenderer.on("{channel}", handler);
      return () => ipcRenderer.removeListener("{channel}", handler);
    }}"#
        ));
    }

    let preload = format!(
        "// preload.ts\nimport {{ contextBridge, ipcRenderer }} from \"electron\";\n\ncontextBridge.exposeInMainWorld(\"{ns}\", {{\n  // {description}\n  {}\n}});",
        preload_methods.join(",\n  ")
    );
    sections.push(format!(
        "## Preload Script\n\n```typescript\n{preload}\n```"
    ));

    let returns = if has_return {
        format!("Promise<{ret_type}>")
    } else {
        "void".into()
    };
    let invoke_decl = format!("  {camel}: ({args_param}) => {returns};\n");
    let on_decl = format!("  on{pascal}: (callback: ({data_param}) => void) => () => void;\n");
    let members = match direction {
        "main-to-renderer" => on_decl,
        "bidirectional" => invoke_decl + &on_decl,
        _ => invoke_decl,
    };
    let type_decl = format!(
        "// src/types/electron.d.ts\ninterface {ns_type}Api {{\n{members}}}\n\ndeclare global {{\n  interface Window {{\n    {ns}: {ns_type}Api;\n  }}\n}}\n\nexport {{}};"
    );
    sections.push(format!(
        "## Type Declarations\n\n```typescript\n{type_decl}\n```"
    ));

    let call_args = pick(has_args, "args", "");
    let listener = format!(
        "const cleanup = window.{ns}.on{pascal}(({}) => {{\n  console.log(\"Received from main:\"{});\n}});\n\n// Clean up listener when component unmounts\n// cleanup();",
        pick(has_args, "data", ""),
        pick(has_args, ", data", "")
    );
    let header = "// In your renderer (React/Vue/Svelte component, etc.)";
    let renderer_usage = match direction {
        "main-to-renderer" => format!("{header}\n{listener}"),
        "bidirectional" if has_return => format!(
            "{header}\n\n// Send to main and get response\nconst result = await window.{ns}.{camel}({call_args});\n\n// Listen for main-initiated messages\n{listener}"
        ),
        "bidirectional" => format!(
            "{header}\n\n// Send to main\nwindow.{ns}.{camel}({call_args});\n\n// Listen for main-initiated messages\n{listener}"
        ),
        _ if has_return => format!(
            "{header}\nconst result = await window.{ns}.{camel}({call_args});\nconsole.log(result);"
        ),
        _ => format!("{header}\nwindow.{ns}.{camel}({call_args});"),
    };
    sections.push(format!(
        "## Renderer Usage\n\n```typescript\n{renderer_usage}\n```"
    ));

    let last_note = pick(
        sends,
        "Consider validating `event.senderFrame.url` in the main process handler to restrict which pages can invoke this channel",
        "Main-to-renderer messages should only be sent to trusted BrowserWindow instances",
    );
    sections.push(format!(
        r"## Security Notes

- The preload script wraps ipcRenderer methods in specific functions -- never expose `ipcRenderer` directly
- Channel name `{channel}` is hardcoded in the preload, preventing injection of arbitrary channels
- The contextBridge serializes all data via the structured clone algorithm (no functions, DOM nodes, or prototypes cross the boundary)
- {last_note}"
    ));

    sections.join("\n\n")
}

pub fn generate_preload_bridge(input: Args) -> String {
    let ns = input.str_or("namespace", "electronAPI");
    let ns_type = cap(ns);
    let mut method_lines: Vec<String> = Vec::new();
    let mut type_lines: Vec<String> = Vec::new();

    for m in input.arr("methods").map(Vec::as_slice).unwrap_or_default() {
        let m = m.as_object().map(Args);
        let Some(m) = m else { continue };
        let name = m.str("name").unwrap_or("undefined");
        let channel = js::json_str(m.str("channel").unwrap_or(""));
        let args = m.str_or("args", "");
        let has_args = !args.is_empty() && args != "void";
        let desc = match m.str("description").filter(|d| !d.is_empty()) {
            Some(d) => format!("  // {}\n", js::one_line(d)),
            None => String::new(),
        };
        let param = if has_args {
            format!("args: {args}")
        } else {
            String::new()
        };
        let pass = pick(has_args, ", args", "");

        match m.str("type").unwrap_or("") {
            "invoke" => {
                let ret = m.str_or("returnType", "void");
                method_lines.push(format!(
                    "{desc}    {name}: ({param}): Promise<{ret}> => ipcRenderer.invoke({channel}{pass}),"
                ));
                type_lines.push(format!("  {name}({param}): Promise<{ret}>;"));
            }
            "send" => {
                method_lines.push(format!(
                    "{desc}    {name}: ({param}): void => ipcRenderer.send({channel}{pass}),"
                ));
                type_lines.push(format!("  {name}({param}): void;"));
            }
            _ => {
                let arg_type = m.str_or("args", "unknown");
                method_lines.push(format!(
                    r"{desc}    {name}: (callback: (data: {arg_type}) => void): (() => void) => {{
      const handler = (_event: Electron.IpcRendererEvent, data: {arg_type}) => callback(data);
      ipcRenderer.on({channel}, handler);
      return () => ipcRenderer.removeListener({channel}, handler);
    }},"
                ));
                type_lines.push(format!(
                    "  {name}(callback: (data: {arg_type}) => void): () => void;"
                ));
            }
        }
    }

    let preload = format!(
        "// preload.ts\nimport {{ contextBridge, ipcRenderer }} from \"electron\";\n\ncontextBridge.exposeInMainWorld(\"{ns}\", {{\n{}\n}});",
        method_lines.join("\n\n")
    );
    let types = format!(
        "// src/types/electron.d.ts\nexport interface {ns_type} {{\n{}\n}}\n\ndeclare global {{\n  interface Window {{\n    {ns}: {ns_type};\n  }}\n}}",
        type_lines.join("\n")
    );

    [
        format!("# Preload Bridge: window.{ns}\n"),
        format!("## preload.ts\n\n```typescript\n{preload}\n```"),
        format!("## Type Declarations\n\n```typescript\n{types}\n```"),
        r"## Security Checklist

- [x] Uses contextBridge.exposeInMainWorld (not direct window assignment)
- [x] Each method wraps a specific channel (no generic send/invoke exposure)
- [x] Event listeners return cleanup functions to prevent memory leaks
- [x] ipcRenderer is never exposed directly to the renderer
- [ ] Validate event.senderFrame.url in each ipcMain.handle/on handler
- [ ] Enable contextIsolation: true in BrowserWindow webPreferences (default since Electron 12)
- [ ] Enable sandbox: true in BrowserWindow webPreferences (default since Electron 20)"
            .into(),
    ]
    .join("\n\n")
}

struct Finding {
    severity: &'static str,
    issue: &'static str,
    detail: &'static str,
    fix: &'static str,
}

pub fn audit_ipc_security(input: Args) -> String {
    let preload_code = input.str_or("preloadCode", "");
    let main_code = input.str_or("mainCode", "");
    let renderer_code = input.str_or("rendererCode", "");
    let mut findings: Vec<Finding> = Vec::new();

    if !preload_code.is_empty() {
        // Comments stripped, strings kept: checks key off string contents.
        let code = strip_comments(preload_code);

        if exposes_raw_ipc_renderer(&code) {
            findings.push(Finding {
                severity: "CRITICAL",
                issue: "Raw ipcRenderer exposed through contextBridge",
                detail: "Passing ipcRenderer directly (or its methods like .send, .invoke, .on) allows the renderer to send messages on ANY channel, bypassing your intended API surface. This enables prototype pollution attacks.",
                fix: "Wrap each IPC call in a dedicated function that hardcodes the channel name:\n```typescript\n// BAD\ncontextBridge.exposeInMainWorld('api', { ipcRenderer })\n\n// GOOD\ncontextBridge.exposeInMainWorld('api', {\n  getData: () => ipcRenderer.invoke('get-data')\n})\n```",
            });
        }

        if js::test(r"ipcRenderer\.on\s*\(", "", &code)
            && !js::test("removeListener|removeAllListeners", "", &code)
        {
            findings.push(Finding {
                severity: "LOW",
                issue: "IPC listener without cleanup function",
                detail: "ipcRenderer.on() listeners persist across page navigations in SPAs. Without a cleanup mechanism, listeners accumulate and cause memory leaks.",
                fix: "Return a cleanup function that removes the listener:\n```typescript\nonUpdate: (callback) => {\n  const handler = (_event, data) => callback(data);\n  ipcRenderer.on('update', handler);\n  return () => ipcRenderer.removeListener('update', handler);\n}\n```",
            });
        }

        if js::test(r"ipcRenderer\.sendSync\s*\(", "", &code) {
            findings.push(Finding {
                severity: "LOW",
                issue: "Synchronous IPC (ipcRenderer.sendSync) detected",
                detail: "sendSync blocks the entire renderer process until the main process responds. This causes the UI to freeze and is almost never necessary since Electron 7 introduced ipcRenderer.invoke().",
                fix: "Replace with ipcRenderer.invoke() and ipcMain.handle():\n```typescript\n// BAD\nconst result = ipcRenderer.sendSync('get-data');\n\n// GOOD\nconst result = await ipcRenderer.invoke('get-data');\n```",
            });
        }

        if js::test(r#"require\s*\(\s*['"]electron['"]\s*\)"#, "", &code)
            && !code.contains("contextBridge")
        {
            findings.push(Finding {
                severity: "CRITICAL",
                issue: "Electron imported without contextBridge usage",
                detail: "This preload script imports electron but doesn't use contextBridge, suggesting it may be relying on nodeIntegration or disabled contextIsolation.",
                fix: "Use contextBridge.exposeInMainWorld() to safely expose APIs to the renderer.",
            });
        }

        // `=(?!=)`: a comparison like `typeof window.api === ...` is a read.
        if js::test(r"(?:window|globalThis)\.\w+\s*=(?:[^=]|$)", "", &code) {
            findings.push(Finding {
                severity: "HIGH",
                issue: "Direct window property assignment in preload",
                detail: "Assigning directly to window.* bypasses contextBridge protections when contextIsolation is enabled (the property won't be visible in the renderer). If contextIsolation is disabled, this is a security risk as renderer code can modify the prototype chain.",
                fix: "Use contextBridge.exposeInMainWorld() instead of direct window assignment.",
            });
        }
    }

    if !main_code.is_empty() {
        let code = strip_comments(main_code);

        // Sender validation needs an actual origin read, not `event.sender`.
        if js::test(r"ipcMain\.(handle|on)\s*\(", "", &code)
            && !js::test(
                r"senderFrame\s*\.\s*(?:url|origin)\b|sender\s*\.\s*getURL\s*\(",
                "",
                &code,
            )
        {
            findings.push(Finding {
                severity: "MEDIUM",
                issue: "IPC handlers without sender validation",
                detail: "IPC handlers don't validate the sender's origin. Any renderer (including injected web content in a webview) can invoke these handlers.",
                fix: "Validate event.senderFrame.url in security-sensitive handlers:\n```typescript\nipcMain.handle('sensitive-action', (event, args) => {\n  const url = new URL(event.senderFrame.url);\n  if (url.protocol !== 'file:' && url.origin !== 'https://your-app.com') {\n    throw new Error('Unauthorized');\n  }\n  // ... handle\n});\n```",
            });
        }

        if has_unsafe_open_external(&code) {
            findings.push(Finding {
                severity: "HIGH",
                issue: "shell.openExternal with potentially unvalidated URL",
                detail: "shell.openExternal can execute arbitrary commands via protocol handlers (e.g., file://, smb://). If the URL comes from user input or renderer, it must be validated.",
                fix: "Validate the URL protocol before opening:\n```typescript\nconst url = new URL(untrustedUrl);\nif (url.protocol === 'https:' || url.protocol === 'http:') {\n  shell.openExternal(url.toString());\n}\n```",
            });
        }
    }

    if !renderer_code.is_empty() {
        let code = strip_comments(renderer_code);
        if js::test(r#"require\s*\(\s*['"]electron['"]\s*\)"#, "", &code)
            || js::test(r#"from\s+['"]electron['"]"#, "", &code)
        {
            findings.push(Finding {
                severity: "CRITICAL",
                issue: "Direct electron import in renderer code",
                detail: "Importing electron directly in the renderer requires nodeIntegration to be enabled, which is a major security risk. The renderer should only access Electron APIs through the preload bridge (window.electronAPI).",
                fix: "Access Electron features through the preload bridge:\n```typescript\n// BAD (renderer)\nimport { ipcRenderer } from 'electron';\n\n// GOOD (renderer)\nwindow.electronAPI.myMethod();\n```",
            });
        }
    }

    if preload_code.is_empty() && main_code.is_empty() && renderer_code.is_empty() {
        return "Please provide at least one of: preloadCode, mainCode, or rendererCode to analyze.".into();
    }
    if findings.is_empty() {
        return "# IPC Security Audit: PASSED\n\nNo security issues detected in the provided code. Note: this is a static analysis -- always review the full application context.".into();
    }

    let rank = |s: &str| match s {
        "CRITICAL" => 0,
        "HIGH" => 1,
        "MEDIUM" => 2,
        "LOW" => 3,
        _ => 4,
    };
    findings.sort_by_key(|f| rank(f.severity));
    let crit = findings.iter().filter(|f| f.severity == "CRITICAL").count();
    let high = findings.iter().filter(|f| f.severity == "HIGH").count();
    let verdict = if crit > 0 {
        "FAIL"
    } else if high > 0 {
        "NEEDS ATTENTION"
    } else {
        "ISSUES FOUND"
    };
    let header = format!(
        "# IPC Security Audit: {verdict}\n\nFound {} issue(s): {crit} critical, {high} high, {} other\n",
        findings.len(),
        findings.len() - crit - high
    );
    let body: Vec<String> = findings
        .iter()
        .enumerate()
        .map(|(i, f)| {
            format!(
                "## {}. [{}] {}\n\n{}\n\n### Fix\n\n{}",
                i + 1,
                f.severity,
                f.issue,
                f.detail,
                f.fix
            )
        })
        .collect();
    format!("{header}\n{}", body.join("\n\n---\n\n"))
}

pub fn generate_window_manager(input: Args) -> String {
    let persist = input.bool("persistState") != Some(false);
    let windows: Vec<Args> = input
        .arr("windows")
        .map(|a| a.iter().filter_map(Value::as_object).map(Args).collect())
        .unwrap_or_default();
    let type_of = |w: &Args| w.str_or("type", "normal").to_string();
    let id_of = |w: &Args| w.str("id").unwrap_or("undefined").to_string();
    // `w.width || 800`: 0 falls back to the default.
    let dim = |w: &Args, k: &str, d: f64| js::num(w.num(k).filter(|v| *v != 0.0).unwrap_or(d));

    // The modal parent is chosen at codegen time: the first non-modal window.
    let parent_id = windows.iter().find(|w| type_of(w) != "modal").map(id_of);

    let window_configs: Vec<String> = windows
        .iter()
        .map(|w| {
            let ty = type_of(w);
            // JSON.stringify keeps a quote or newline in the title from
            // breaking out of the emitted source.
            let mut opts = vec![
                format!(
                    "      title: {},",
                    js::json_str(w.str("title").unwrap_or(""))
                ),
                format!("      width: {},", dim(w, "width", 800.0)),
                format!("      height: {},", dim(w, "height", 600.0)),
            ];
            if ty == "modal" {
                opts.push("      modal: true,".into());
            }
            if ty == "panel" {
                opts.push("      alwaysOnTop: true,".into());
                opts.push("      type: \"panel\",".into());
            }
            opts.push("      webPreferences: {".into());
            opts.push("        preload: path.join(__dirname, \"preload.js\"),".into());
            opts.push("        contextIsolation: true,".into());
            opts.push("        sandbox: true,".into());
            opts.push("      },".into());
            format!("    \"{}\": {{\n{}\n    }}", id_of(w), opts.join("\n"))
        })
        .collect();

    let load_cases: Vec<String> = windows
        .iter()
        .map(|w| {
            let id = id_of(w);
            let url = match w.str("url").filter(|u| !u.is_empty()) {
                Some(u) => u.to_string(),
                None if id == "main" => "/".into(),
                None => format!("/{id}.html"),
            };
            format!(
                "      case \"{id}\":\n        if (isDev) {{\n          win.loadURL(`${{DEV_URL}}{url}`);\n        }} else {{\n          win.loadFile(path.join(__dirname, \"../renderer{url}\"));\n        }}\n        break;"
            )
        })
        .collect();

    let state_code = if persist {
        r#"
  private loadWindowState(id: string): { x?: number; y?: number; width: number; height: number } | null {
    try {
      const statePath = path.join(app.getPath("userData"), "window-state.json");
      const data = JSON.parse(fs.readFileSync(statePath, "utf-8"));
      return data[id] || null;
    } catch {
      return null;
    }
  }

  private saveWindowState(id: string, win: BrowserWindow): void {
    try {
      const statePath = path.join(app.getPath("userData"), "window-state.json");
      let data: Record<string, unknown> = {};
      try {
        data = JSON.parse(fs.readFileSync(statePath, "utf-8"));
      } catch { /* first save */ }
      const bounds = win.getBounds();
      data[id] = { x: bounds.x, y: bounds.y, width: bounds.width, height: bounds.height };
      fs.writeFileSync(statePath, JSON.stringify(data, null, 2));
    } catch { /* non-critical */ }
  }"#
    } else {
        ""
    };
    let state_restore = if persist {
        "\n    // Restore saved position/size\n    const savedState = this.loadWindowState(id);\n    if (savedState) {\n      Object.assign(opts, savedState);\n    }"
    } else {
        ""
    };
    let state_save = if persist {
        "\n    win.on(\"close\", () => {\n      this.saveWindowState(id, win);\n    });"
    } else {
        ""
    };
    let parent_block = match &parent_id {
        Some(p) => format!(
            "if (config.modal && id !== \"{p}\") {{\n      const parent = this.windows.get(\"{p}\");\n      if (parent && !parent.isDestroyed()) opts.parent = parent;\n    }}"
        ),
        None => "// No non-modal window in the config -- modal windows will open without\n    // a parent. If you want modal-with-parent behavior, add a non-modal\n    // anchor window (e.g. id: \"main\", type: \"normal\") to your config.".into(),
    };

    let code = [
        "// src/main/window-manager.ts\nimport { BrowserWindow, app } from \"electron\";\nimport * as path from \"node:path\";",
        if persist { "\nimport * as fs from \"node:fs\";" } else { "" },
        r#"

const isDev = !app.isPackaged;
const DEV_URL = process.env.ELECTRON_DEV_URL || "http://localhost:5173";

interface WindowConfig {
  title: string;
  width: number;
  height: number;
  modal?: boolean;
  alwaysOnTop?: boolean;
  type?: string;
  webPreferences: {
    preload: string;
    contextIsolation: boolean;
    sandbox: boolean;
  };
}

export class WindowManager {
  private windows = new Map<string, BrowserWindow>();

  private configs: Record<string, WindowConfig> = {
"#,
        &window_configs.join(",\n"),
        "\n  };\n",
        state_code,
        r#"

  createWindow(id: string): BrowserWindow {
    // Return existing window if already open
    const existing = this.windows.get(id);
    if (existing && !existing.isDestroyed()) {
      existing.focus();
      return existing;
    }

    const config = this.configs[id];
    if (!config) {
      throw new Error(`Unknown window: ${id}`);
    }

    const opts: Electron.BrowserWindowConstructorOptions = { ...config };
    // Modal windows need a live parent reference. configs is a static class
    // field, so we can't bake the parent in there -- resolve it here, at the
    // moment the modal is opened, from the current windows map.
    "#,
        &parent_block,
        state_restore,
        r#"

    const win = new BrowserWindow(opts);
    this.windows.set(id, win);

    win.on("closed", () => {
      this.windows.delete(id);
    });"#,
        state_save,
        r#"

    this.loadContent(id, win);
    return win;
  }

  private loadContent(id: string, win: BrowserWindow): void {
    switch (id) {
"#,
        &load_cases.join("\n"),
        r#"
      default:
        throw new Error(`No content configured for window: ${id}`);
    }
  }

  getWindow(id: string): BrowserWindow | undefined {
    const win = this.windows.get(id);
    return win && !win.isDestroyed() ? win : undefined;
  }

  sendToWindow(id: string, channel: string, ...args: unknown[]): void {
    const win = this.getWindow(id);
    if (win) {
      win.webContents.send(channel, ...args);
    }
  }

  broadcast(channel: string, ...args: unknown[]): void {
    for (const [, win] of this.windows) {
      if (!win.isDestroyed()) {
        win.webContents.send(channel, ...args);
      }
    }
  }

  closeAll(): void {
    for (const [, win] of this.windows) {
      if (!win.isDestroyed()) {
        win.close();
      }
    }
  }

  get openWindowIds(): string[] {
    return [...this.windows.entries()]
      .filter(([, win]) => !win.isDestroyed())
      .map(([id]) => id);
  }
}

export const windowManager = new WindowManager();"#,
    ]
    .concat();

    let usage = r#"// src/main/index.ts
import { app } from "electron";
import { windowManager } from "./window-manager.js";

app.whenReady().then(() => {
  windowManager.createWindow("main");
});

app.on("window-all-closed", () => {
  if (process.platform !== "darwin") app.quit();
});

app.on("activate", () => {
  if (windowManager.openWindowIds.length === 0) {
    windowManager.createWindow("main");
  }
});

// Open other windows as needed:
// windowManager.createWindow("settings");
// windowManager.sendToWindow("main", "data-updated", payload);
// windowManager.broadcast("theme-changed", "dark");"#;

    format!(
        "# Window Manager\n\n## window-manager.ts\n\n```typescript\n{code}\n```\n\n## Usage in main process\n\n```typescript\n{usage}\n```"
    )
}

const TOPICS: &[&str] = &[
    "overview",
    "main-process",
    "renderer-process",
    "preload-scripts",
    "context-isolation",
    "sandbox",
    "utility-process",
    "ipc-patterns",
];

pub fn explain_process_model(input: Args) -> String {
    let topic = input.str("topic").unwrap_or("undefined");
    let mut ver = ELECTRON_STABLE as f64;
    if let Some(v) = input.str("electronVersion").filter(|s| !s.is_empty())
        && let Some(p) = js::parse_int(v).filter(|p| p.is_finite())
    {
        ver = p;
    }
    let v12 = ver >= 12.0;
    let v20 = ver >= 20.0;
    let v24 = ver >= 24.0;
    let v45 = ver >= 45.0;

    match topic {
        "overview" => [
            r"# Electron Process Model Overview

Electron apps run in multiple processes, similar to Chromium:

```
+---------------------------------------------+
|                MAIN PROCESS                  |
|  (Node.js -- one per app)                    |
|                                              |
|  * App lifecycle (app module)               |
|  * Creates BrowserWindows                   |
|  * Native APIs (dialog, menu, tray, etc.)   |
|  * IPC handler (ipcMain)                    |
|  * File system, networking, databases       |
+---------------------------------------------+
|         ^ IPC (structured clone) v          |
+--------------+--------------+---------------+
|  RENDERER 1  |  RENDERER 2  |  RENDERER N   |
|  (Chromium)  |  (Chromium)  |  (Chromium)   |
|              |              |               |
|  * HTML/CSS  |  * HTML/CSS  |  * HTML/CSS   |
|  * React/Vue |  * React/Vue |  * React/Vue  |
|  * DOM APIs  |  * DOM APIs  |  * DOM APIs   |
|              |              |               |
|  preload.js  |  preload.js  |  preload.js   |
|  (bridge)    |  (bridge)    |  (bridge)     |
+--------------+--------------+---------------+
```

## Key Rules

1. **Main process** = Node.js. Has full OS access. There is exactly one.
2. **Renderer process** = Chromium tab. One per BrowserWindow. ",
            pick(v20, "Sandboxed by default (Electron 20+).", "Not sandboxed by default in your version -- consider enabling it."),
            "\n3. **Preload script** = Runs in the renderer but ",
            pick(v12, "in an isolated context (contextIsolation, default since Electron 12)", "shares the window context in your version -- enable contextIsolation for security"),
            r". It bridges main <-> renderer via contextBridge.
4. **IPC** = The ONLY way to communicate between processes. Data is serialized via structured clone (no functions, no DOM nodes, no class instances).
5. **No shared memory** -- processes cannot access each other's variables directly.",
        ]
        .concat(),

        "main-process" => [
            r#"# Main Process

The main process is the entry point of your Electron app. It runs Node.js and has full access to the operating system.

## Responsibilities

- **App lifecycle**: startup, quit, single-instance lock
- **Window management**: creating/destroying BrowserWindows
- **Native features**: menus, dialogs, notifications, tray, global shortcuts
- **System integration**: protocol handlers, deep links, file associations
- **IPC handlers**: responding to renderer requests via ipcMain.handle()
- **Background work**: database access, file I/O, networking

## What runs here

```typescript
// main.ts -- this is your main process
import { app, BrowserWindow, ipcMain } from "electron";

app.whenReady().then(() => {
  const win = new BrowserWindow({
    webPreferences: {
      preload: path.join(__dirname, "preload.js"),
      contextIsolation: true,  // "#,
            pick(v12, "default since Electron 12", "set explicitly for your version"),
            "\n      sandbox: true,            // ",
            pick(v20, "default since Electron 20", "set explicitly for your version"),
            r#"
    },
  });
  win.loadFile("index.html");
});

// Handle renderer requests
ipcMain.handle("read-file", async (event, filePath: string) => {
  return fs.promises.readFile(filePath, "utf-8");
});
```

## Common mistakes

- **Blocking the main process**: Heavy computation or synchronous I/O freezes ALL windows. Use utility processes or worker threads.
- **Not handling app lifecycle on macOS**: macOS apps stay running when all windows close. Handle the `activate` event to recreate windows.
- **Creating too many BrowserWindows**: Each window costs 150-250MB. Consider BrowserView or tabs instead."#,
        ]
        .concat(),

        "renderer-process" => [
            r"# Renderer Process

Each BrowserWindow runs in its own renderer process -- essentially a Chromium tab.

## What it can do

- Everything a web page can: DOM, CSS, Canvas, WebGL, Web Workers, fetch, WebSocket
- Use any frontend framework: React, Vue, Svelte, Angular, vanilla JS
- Access the window.electronAPI bridge (exposed by the preload script)

## What it CANNOT do",
            pick(v20, " (sandboxed by default since Electron 20)", ""),
            r#"

- Access Node.js APIs (fs, path, child_process, etc.)
- Import native modules
- Access the file system directly
- Create system dialogs, menus, or tray icons
- Directly communicate with other renderer processes

## How it accesses main process features

```typescript
// In the renderer -- uses the preload bridge, NOT electron imports
const fileContent = await window.electronAPI.readFile("/path/to/file");
```

## Common mistakes

- **Importing electron in the renderer**: `import { ipcRenderer } from 'electron'` requires nodeIntegration -- a security risk. Use the preload bridge instead.
- **Thinking `require` works**: "#,
            pick(v20, "With sandbox enabled (default), require() is not available in the renderer.", "With sandbox enabled, require() is not available in the renderer."),
            r" Use a bundler (Vite, webpack).
- **Heavy computation in the renderer**: Blocks the UI thread. Use Web Workers or offload to the main process / utility process.",
        ]
        .concat(),

        "preload-scripts" => [
            r"# Preload Scripts

The preload script is the bridge between main and renderer processes. It runs in the renderer's context but has access to a limited set of Node.js and Electron APIs.

## Available APIs in preload

",
            pick(v20, "With sandbox enabled (default since Electron 20):", "With sandbox enabled:"),
            r"

- `contextBridge` -- expose APIs to the renderer
- `ipcRenderer` -- communicate with main process
- `webFrame` -- control rendering
- `webUtils` -- file path utilities
",
            pick(
                v45,
                "- `process` (limited) and `global`. Since Electron 45 there is no `Buffer`, `setImmediate`, `clearImmediate` or `events` / `timers` / `url` shim -- use `Uint8Array` / `TextEncoder`, `setTimeout` / `queueMicrotask`, `EventTarget` and `URL`, or bundle a polyfill",
                "- Basic Node.js: `Buffer`, `process` (limited), `clearImmediate`, `setImmediate`, `timers` (all but `process` removed in Electron 45)",
            ),
            r#"

**NOT available** (with sandbox): `require`, `fs`, `path`, `child_process`, or any other Node.js module.

## The correct pattern

```typescript
// preload.ts
import { contextBridge, ipcRenderer } from "electron";

// GOOD: Expose specific, wrapped methods
contextBridge.exposeInMainWorld("electronAPI", {
  readFile: (path: string) => ipcRenderer.invoke("read-file", path),
  onUpdate: (callback: (data: string) => void) => {
    const handler = (_event: Electron.IpcRendererEvent, data: string) => callback(data);
    ipcRenderer.on("update", handler);
    return () => ipcRenderer.removeListener("update", handler);
  },
});
```

## Anti-patterns

```typescript
// BAD: Exposing ipcRenderer directly
contextBridge.exposeInMainWorld("api", {
  send: ipcRenderer.send,        // Allows ANY channel
  invoke: ipcRenderer.invoke,    // Allows ANY channel
  on: ipcRenderer.on,            // Leaks event object + prototype
});

// BAD: Direct window assignment (bypassed by contextIsolation)
window.myAPI = { send: ipcRenderer.send };

// BAD: Exposing the entire module
contextBridge.exposeInMainWorld("electron", require("electron"));
```"#,
        ]
        .concat(),

        "context-isolation" => [
            "# Context Isolation\n\n",
            pick(v12, "**Enabled by default since Electron 12.** Your version has this on by default.", "**Not enabled by default in your Electron version.** You should enable it explicitly."),
            r"

## What it does

Context isolation runs the preload script in a separate JavaScript context from the renderer page. This means:

- The renderer page CANNOT access preload variables, functions, or prototypes
- The preload CANNOT access renderer page variables
- `window` in the preload and `window` in the renderer are different objects
- The only bridge is `contextBridge.exposeInMainWorld()`

## Why it matters

Without context isolation, a compromised renderer (e.g., via XSS in loaded web content) could:

1. Override preload functions to intercept IPC calls
2. Modify prototypes to hijack `ipcRenderer.invoke`
3. Access Node.js APIs exposed to the preload

## Configuration

```typescript
new BrowserWindow({
  webPreferences: {
    contextIsolation: true,  // ",
            pick(v12, "default", "SET THIS"),
            r#"
    preload: path.join(__dirname, "preload.js"),
  },
});
```

## The mental model

```
+-------------------------------------+
|         Renderer Process            |
|                                     |
|  +--------------+ +--------------+ |
|  | Preload      | | Web Page     | |
|  | Context      | | Context      | |
|  |              | |              | |
|  | ipcRenderer  | | React/Vue    | |
|  | contextBridge| | Your app UI  | |
|  |              | |              | |
|  | window (A)   | | window (B)   | |
|  +------+-------+ +------+-------+ |
|         |                 |         |
|         +--contextBridge--+         |
|         (structured clone)          |
+-------------------------------------+
```"#,
        ]
        .concat(),

        "sandbox" => [
            "# Sandbox\n\n",
            pick(v20, "**Enabled by default since Electron 20.** Your version has this on by default.", "**Not enabled by default in your Electron version.** You should enable it explicitly with sandbox: true."),
            r"

## What it does

The sandbox restricts the preload script to a limited set of APIs. It prevents preload from using:

- `require()` -- can't load arbitrary Node.js modules
- `fs`, `path`, `child_process`, etc. -- no direct file system or process access
- `module`, `__filename`, `__dirname` -- not available

## What's still available in a sandboxed preload

- `contextBridge` -- expose APIs to renderer
- `ipcRenderer` -- communicate with main process
- `webFrame` -- control rendering
- `webUtils` -- file utilities
- `process` -- limited (versions, platform, env subset)
",
            pick(
                v45,
                "- No `Buffer`, `setImmediate` / `clearImmediate` or `events` / `timers` / `url` shims since Electron 45 -- use Web APIs (`Uint8Array`, `TextEncoder`, `setTimeout`, `EventTarget`, `URL`) or bundle a polyfill",
                "- `Buffer`, timers (removed in Electron 45)",
            ),
            r#"

## How to work with it

Since preload can't use `require()`, you need a bundler to compile your preload:

```typescript
// vite.config.ts (electron-vite)
export default defineConfig({
  main: { /* main process config */ },
  preload: {
    build: {
      rollupOptions: {
        external: ["electron"],  // Keep electron as external
      },
    },
  },
  renderer: { /* renderer config */ },
});
```

## Configuration

```typescript
new BrowserWindow({
  webPreferences: {
    sandbox: true,  // "#,
            pick(v20, "default", "SET THIS"),
            r#"
    preload: path.join(__dirname, "preload.js"),
    contextIsolation: true,
  },
});
```

## Disabling sandbox (when needed)

Some use cases require an unsandboxed preload (e.g., native module access in preload). This is a security tradeoff:

```typescript
webPreferences: {
  sandbox: false,  // WARNING: only if absolutely necessary
}
```

If you disable sandbox, ensure contextIsolation remains true and never load untrusted content."#,
        ]
        .concat(),

        "utility-process" => [
            "# Utility Processes\n\n",
            pick(v24, "Available since Electron 22, stable API since Electron 24.", "Available since Electron 22."),
            r#"

## What are they?

Utility processes are child processes spawned by the main process that run Node.js code. They're Electron's answer to "how do I do heavy work without blocking the main process?"

## When to use them

- CPU-intensive work (image processing, data parsing, compression)
- Long-running background tasks (file watching, sync engines)
- Isolating crash-prone native modules
- Running untrusted code safely

## How they work

```typescript
// main process
import { utilityProcess } from "electron";

const child = utilityProcess.fork(path.join(__dirname, "worker.js"));

// Send data to the utility process
child.postMessage({ type: "process-data", payload: largeData });

// Receive results
child.on("message", (result) => {
  console.log("Worker result:", result);
});

// Handle exit
child.on("exit", (code) => {
  console.log("Worker exited with code:", code);
});
```

```typescript
// worker.js (utility process)
process.parentPort.on("message", (e) => {
  const { type, payload } = e.data;
  if (type === "process-data") {
    const result = heavyComputation(payload);
    process.parentPort.postMessage({ type: "result", data: result });
  }
});
```

## Utility process vs Worker Thread

| Feature | Utility Process | Worker Thread |
|---------|----------------|---------------|
| Isolation | Separate V8 + process | Separate V8, same process |
| Crash impact | Only the utility process crashes | Can crash the main process |
| Node.js APIs | Full access | Full access |
| Electron APIs | None | None |
| Communication | MessagePort (postMessage) | MessagePort (postMessage) |
| Memory | Separate heap | Shared ArrayBuffers possible |
| Use case | Crash isolation, heavy tasks | Lighter parallelism |"#,
        ]
        .concat(),

        "ipc-patterns" => r#"# IPC Communication Patterns

## Pattern 1: Renderer -> Main (request/response) -- RECOMMENDED

```typescript
// Main process
ipcMain.handle("get-user", async (event, userId: string) => {
  return await db.getUser(userId);  // Return value sent back to renderer
});

// Preload
contextBridge.exposeInMainWorld("api", {
  getUser: (id: string) => ipcRenderer.invoke("get-user", id),
});

// Renderer
const user = await window.api.getUser("123");
```

## Pattern 2: Renderer -> Main (fire-and-forget)

```typescript
// Main process
ipcMain.on("log-event", (event, data: { action: string }) => {
  analytics.track(data.action);  // No response needed
});

// Preload
contextBridge.exposeInMainWorld("api", {
  logEvent: (action: string) => ipcRenderer.send("log-event", { action }),
});

// Renderer
window.api.logEvent("button-clicked");
```

## Pattern 3: Main -> Renderer (push)

```typescript
// Main process
function notifyRenderer(win: BrowserWindow, data: unknown) {
  win.webContents.send("data-updated", data);
}

// Preload
contextBridge.exposeInMainWorld("api", {
  onDataUpdated: (callback: (data: unknown) => void) => {
    const handler = (_e: Electron.IpcRendererEvent, data: unknown) => callback(data);
    ipcRenderer.on("data-updated", handler);
    return () => ipcRenderer.removeListener("data-updated", handler);
  },
});

// Renderer
const cleanup = window.api.onDataUpdated((data) => {
  console.log("Data updated:", data);
});
// Call cleanup() when component unmounts
```

## Pattern 4: Renderer <-> Renderer (via MessagePort)

```typescript
// Main process -- broker the connection
ipcMain.on("request-port", (event) => {
  const { port1, port2 } = new MessageChannelMain();
  // Send one port to each renderer
  mainWindow.webContents.postMessage("port", null, [port1]);
  event.sender.postMessage("port", null, [port2]);
});

// Preload
contextBridge.exposeInMainWorld("api", {
  onPort: (callback: (port: MessagePort) => void) => {
    ipcRenderer.on("port", (event) => {
      callback(event.ports[0]);
    });
  },
});

// Renderer
window.api.onPort((port) => {
  port.onmessage = (e) => console.log("From other window:", e.data);
  port.postMessage("hello from this window");
});
```

## Serialization rules

IPC uses the structured clone algorithm. These types WORK:
- Primitives, arrays, plain objects, Date, RegExp, Map, Set, ArrayBuffer, TypedArrays, Blob, Error

These types DO NOT WORK:
- Functions, DOM nodes, class instances, Symbol, SharedArrayBuffer (without explicit sharing)"#
            .into(),

        _ => format!(
            "Unknown topic: {topic}. Available topics: {}",
            TOPICS.join(", ")
        ),
    }
}

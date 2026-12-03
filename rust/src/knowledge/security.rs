//! `electron_audit_security`, `electron_configure_fuses`,
//! `electron_configure_csp` and `electron_lint_security`.

use super::ELECTRON_STABLE;
use super::js::{self, Args};
use super::static_analysis::{
    exposes_raw_ipc_renderer, strip_comments, strip_comments_and_strings, strip_html_comments,
    unsafe_open_external_call_sites,
};

// Electron's support policy: current stable + previous two majors.
const SUPPORTED_MIN: i64 = ELECTRON_STABLE - 2;
const SUPPORTED_MAX: i64 = ELECTRON_STABLE;

struct Check {
    id: u32,
    name: &'static str,
    status: &'static str,
    detail: String,
}

/// `/http:\/\/(?!localhost|127\.0\.0\.1|0\.0\.0\.0|\[::1\])/`: an `http://`
/// URL that is not a local-dev address.
fn has_insecure_http(code: &str) -> bool {
    code.match_indices("http://").any(|(i, m)| {
        let rest = &code[i + m.len()..];
        !["localhost", "127.0.0.1", "0.0.0.0", "[::1]"]
            .iter()
            .any(|p| rest.starts_with(p))
    })
}

pub fn audit_security(input: Args) -> String {
    let mut checks: Vec<Check> = Vec::new();
    let bw_config = input.str_or("browserWindowConfig", "");
    // JS-shaped inputs lose comments; HTML loses only HTML comments.
    let main_code = strip_comments(input.str_or("mainCode", ""));
    let pkg_json = input.str_or("packageJson", "");
    let preload = strip_comments(input.str_or("preloadCode", ""));
    let html = strip_html_comments(input.str_or("htmlContent", ""));

    let mut ver = ELECTRON_STABLE as f64;
    if let Some(v) = input.str("electronVersion").filter(|s| !s.is_empty()) {
        if let Some(p) = js::parse_int(v).filter(|p| p.is_finite()) {
            ver = p;
        }
    } else if !pkg_json.is_empty()
        && let Some(c) = js::re(r#""electron"\s*:\s*"[^"]*?(\d+)"#, "").captures(pkg_json)
        && let Some(p) = js::parse_int(&c[1]).filter(|p| p.is_finite())
    {
        ver = p;
    }

    // 1. HTTPS content
    let url_code: Vec<&str> = [
        bw_config,
        main_code.as_str(),
        preload.as_str(),
        html.as_str(),
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect();
    let url_code = url_code.join("\n");
    if !url_code.is_empty() {
        let has_http = has_insecure_http(&url_code);
        checks.push(Check {
            id: 1,
            name: "Only load secure content (HTTPS)",
            status: if has_http { "FAIL" } else { "PASS" },
            detail: if has_http {
                "Found non-HTTPS URLs in the provided code. Remote content should be loaded over HTTPS.".into()
            } else {
                "No insecure HTTP URLs detected.".into()
            },
        });
    }

    if !bw_config.is_empty() {
        // 2. nodeIntegration
        let node_int = js::test(r"nodeIntegration\s*:\s*true", "", bw_config);
        checks.push(Check {
            id: 2,
            name: "Do not enable nodeIntegration",
            status: if node_int { "FAIL" } else { "PASS" },
            detail: if node_int {
                format!(
                    "CRITICAL: nodeIntegration is enabled. This gives the renderer full Node.js access -- any XSS becomes full RCE. Default is false since Electron 5.{}",
                    if ver >= 5.0 { " You can simply remove this line." } else { "" }
                )
            } else {
                format!(
                    "nodeIntegration is not enabled.{}",
                    if ver >= 5.0 { " (default: false)" } else { "" }
                )
            },
        });

        // 3. contextIsolation
        let ctx_off = js::test(r"contextIsolation\s*:\s*false", "", bw_config);
        checks.push(Check {
            id: 3,
            name: "Enable contextIsolation",
            status: if ctx_off { "FAIL" } else { "PASS" },
            detail: if ctx_off {
                format!(
                    "contextIsolation is disabled. This allows renderer code to modify preload prototypes and intercept IPC calls. Default is true since Electron 12.{}",
                    if ver >= 12.0 {
                        " Remove this line to use the safe default."
                    } else {
                        " Explicitly set contextIsolation: true."
                    }
                )
            } else {
                format!(
                    "contextIsolation is enabled.{}",
                    if ver >= 12.0 { " (default: true)" } else { "" }
                )
            },
        });

        // 4. sandbox
        let sandbox_off = js::test(r"sandbox\s*:\s*false", "", bw_config);
        checks.push(Check {
            id: 4,
            name: "Enable sandbox",
            status: if sandbox_off { "WARN" } else { "PASS" },
            detail: if sandbox_off {
                format!(
                    "Sandbox is explicitly disabled. This gives the preload script full Node.js access. Default is true since Electron 20.{}",
                    if ver >= 20.0 {
                        " Remove sandbox: false unless you have a specific need for unsandboxed preload."
                    } else {
                        " Consider enabling sandbox: true."
                    }
                )
            } else {
                format!(
                    "Sandbox is enabled.{}",
                    if ver >= 20.0 { " (default: true)" } else { "" }
                )
            },
        });

        // 5. webSecurity
        let web_sec_off = js::test(r"webSecurity\s*:\s*false", "", bw_config);
        checks.push(Check {
            id: 5,
            name: "Do not disable webSecurity",
            status: if web_sec_off { "FAIL" } else { "PASS" },
            detail: if web_sec_off {
                "CRITICAL: webSecurity is disabled. This disables same-origin policy and allows loading of insecure content. Never disable this in production.".into()
            } else {
                "webSecurity is not disabled.".into()
            },
        });
    }

    // 6. CSP: an HTML meta tag, or a session.webRequest.onHeadersReceived
    // call in main code that sets Content-Security-Policy.
    let has_csp_in_html = !html.is_empty() && js::test("content-security-policy", "i", &html);
    let has_csp_in_session = !main_code.is_empty()
        && js::test(
            r"session\.[\w.]+\.webRequest\.onHeadersReceived",
            "i",
            &main_code,
        )
        && js::test(r#"["']Content-Security-Policy["']"#, "i", &main_code);
    if !html.is_empty() || has_csp_in_session {
        let has_csp = has_csp_in_html || has_csp_in_session;
        let mut unsafe_directives: Vec<&str> = Vec::new();
        if !html.is_empty() && js::test("unsafe-eval", "", &html) {
            unsafe_directives.push("'unsafe-eval'");
        }
        if !html.is_empty() && js::test("unsafe-inline", "", &html) {
            unsafe_directives.push("'unsafe-inline'");
        }
        checks.push(Check {
            id: 6,
            name: "Define a Content Security Policy",
            status: if !has_csp {
                "FAIL"
            } else if !unsafe_directives.is_empty() {
                "WARN"
            } else {
                "PASS"
            },
            detail: if !has_csp {
                "No Content-Security-Policy found. Add a CSP meta tag in HTML, or set CSP headers via session.defaultSession.webRequest.onHeadersReceived in the main process.".into()
            } else if !unsafe_directives.is_empty() {
                format!(
                    "CSP defined but contains {}. Tighten your CSP to remove {}.",
                    unsafe_directives.join(" and "),
                    if unsafe_directives.len() > 1 { "these directives" } else { "this directive" }
                )
            } else if has_csp_in_session && !has_csp_in_html {
                "CSP is set via session.webRequest.onHeadersReceived in main code. The CSP value itself isn't statically inspected -- verify it manually.".into()
            } else {
                "CSP is defined.".into()
            },
        });
    }

    if !bw_config.is_empty() {
        // 7. allowRunningInsecureContent
        let insecure = js::test(r"allowRunningInsecureContent\s*:\s*true", "", bw_config);
        checks.push(Check {
            id: 7,
            name: "Do not enable allowRunningInsecureContent",
            status: if insecure { "FAIL" } else { "PASS" },
            detail: if insecure {
                "allowRunningInsecureContent is enabled. This allows HTTPS pages to load scripts from HTTP -- a downgrade attack vector.".into()
            } else {
                "allowRunningInsecureContent is not enabled.".into()
            },
        });

        // 8. experimentalFeatures
        let exp = js::test(r"experimentalFeatures\s*:\s*true", "", bw_config);
        checks.push(Check {
            id: 8,
            name: "Do not enable experimental Chromium features",
            status: if exp { "WARN" } else { "PASS" },
            detail: if exp {
                "experimentalFeatures is enabled. These features may have security bugs -- disable in production.".into()
            } else {
                "Experimental features are not enabled.".into()
            },
        });

        // 9. enableBlinkFeatures
        let blink = bw_config.contains("enableBlinkFeatures");
        checks.push(Check {
            id: 9,
            name: "Do not use enableBlinkFeatures",
            status: if blink { "WARN" } else { "PASS" },
            detail: if blink {
                "enableBlinkFeatures is set. Chromium disables certain features for good reason. Avoid enabling them.".into()
            } else {
                "No extra Blink features enabled.".into()
            },
        });
    }

    // 10-12. Preload security
    if !preload.is_empty() {
        if exposes_raw_ipc_renderer(&preload) {
            checks.push(Check {
                id: 10,
                name: "Do not expose ipcRenderer directly",
                status: "FAIL",
                detail: "Raw ipcRenderer is exposed through contextBridge. Wrap each IPC call in a specific function that hardcodes the channel name.".into(),
            });
        }
        // `=(?!=)`: a comparison like `typeof window.api === ...` is a read.
        if js::test(r"(?:window|globalThis)\.\w+\s*=(?:[^=]|$)", "", &preload) {
            checks.push(Check {
                id: 11,
                name: "Use contextBridge, not direct window assignment",
                status: "FAIL",
                detail: "Direct window property assignment detected. Use contextBridge.exposeInMainWorld() instead.".into(),
            });
        }
        if js::test(
            r#"require\s*\(\s*['"]@electron\/remote['"]\s*\)"#,
            "",
            &preload,
        ) {
            checks.push(Check {
                id: 12,
                name: "Do not use @electron/remote",
                status: "WARN",
                detail: "@electron/remote crosses process boundaries unsafely and has known security issues. Migrate to explicit IPC patterns.".into(),
            });
        }
    }

    // 13. Supported Electron version
    if !pkg_json.is_empty() {
        let v = js::num(ver);
        if ver < SUPPORTED_MIN as f64 {
            checks.push(Check {
                id: 13,
                name: "Use a supported Electron version",
                status: "WARN",
                detail: format!("Electron {v} is detected. Only the latest 3 major versions are supported with security patches (currently v{SUPPORTED_MIN}-v{SUPPORTED_MAX}). Upgrade to receive security fixes."),
            });
        } else {
            checks.push(Check {
                id: 13,
                name: "Use a supported Electron version",
                status: "PASS",
                detail: format!("Electron {v} is within the supported range (v{SUPPORTED_MIN}-v{SUPPORTED_MAX})."),
            });
        }
    }

    // 14. shell.openExternal validation
    if !main_code.is_empty() && js::test(r"shell\.openExternal\s*\(", "", &main_code) {
        let unsafe_sites = unsafe_open_external_call_sites(&main_code);
        checks.push(Check {
            id: 14,
            name: "Validate URLs passed to shell.openExternal",
            status: if unsafe_sites.is_empty() { "PASS" } else { "WARN" },
            detail: if unsafe_sites.is_empty() {
                "All shell.openExternal call sites use a hardcoded https:// string literal.".into()
            } else {
                format!("Found {} shell.openExternal call(s) with non-literal or non-https arguments. shell.openExternal can invoke protocol handlers like file:// and smb:// -- validate the URL's protocol before opening untrusted input.", unsafe_sites.len())
            },
        });
    }

    // 15. file:// protocol usage
    if !main_code.is_empty() && js::test(r#"['"`]file:\/\/"#, "", &main_code) {
        checks.push(Check {
            id: 15,
            name: "Avoid file:// for app content",
            status: "WARN",
            detail: "file:// URL detected in main code. The file:// protocol bypasses CORS and grants unusual privileges; prefer protocol.handle() with a custom scheme for loading app content.".into(),
        });
    }

    // 16. <webview> tag
    if !html.is_empty() && js::test(r"<webview\b", "i", &html) {
        checks.push(Check {
            id: 16,
            name: "Avoid the <webview> tag",
            status: "WARN",
            detail: "<webview> tag detected. The webview tag has known security issues and a complex security model -- prefer BrowserView / WebContentsView for embedding remote or untrusted content.".into(),
        });
    }

    // 17 / 18 apply only to code that actually constructs a window.
    let constructs_window = js::test(r"new\s+(?:BrowserWindow|BaseWindow)\s*\(", "", &main_code);
    if constructs_window {
        let has_guard = main_code.contains("will-navigate");
        checks.push(Check {
            id: 17,
            name: "Restrict navigation with will-navigate",
            status: if has_guard { "PASS" } else { "WARN" },
            detail: if has_guard {
                "will-navigate handler detected.".into()
            } else {
                "No will-navigate handler. Without one, the renderer can navigate to arbitrary URLs that may exploit the parent's webPreferences.".into()
            },
        });
        let has_guard = main_code.contains("setWindowOpenHandler");
        checks.push(Check {
            id: 18,
            name: "Restrict new-window creation with setWindowOpenHandler",
            status: if has_guard { "PASS" } else { "WARN" },
            detail: if has_guard {
                "setWindowOpenHandler detected.".into()
            } else {
                "No setWindowOpenHandler. window.open() in the renderer creates new BrowserWindows that inherit the parent's webPreferences -- attach a handler to deny or sandbox them.".into()
            },
        });
    }

    // 19. IPC sender validation: an actual origin read, not `event.sender.send`.
    if !main_code.is_empty() && js::test(r"ipcMain\.(handle|on)\s*\(", "", &main_code) {
        let has_guard = js::test(
            r"senderFrame\s*\.\s*(?:url|origin)\b|sender\s*\.\s*getURL\s*\(",
            "",
            &main_code,
        );
        checks.push(Check {
            id: 19,
            name: "Validate IPC sender",
            status: if has_guard { "PASS" } else { "WARN" },
            detail: if has_guard {
                "IPC handlers read event.senderFrame.url / .origin (or sender.getURL()) -- ensure security-sensitive handlers actually compare it against an allowlist, not just read it.".into()
            } else {
                "No IPC sender validation detected. Any frame (including injected web content in a webview) can invoke ipcMain handlers; check event.senderFrame.url in security-sensitive ones.".into()
            },
        });
    }

    if checks.is_empty() {
        return "Please provide at least one of: browserWindowConfig, mainCode, packageJson, preloadCode, or htmlContent to audit.".into();
    }

    let count = |s: &str| checks.iter().filter(|c| c.status == s).count();
    let (passed, failed, warned) = (count("PASS"), count("FAIL"), count("WARN"));

    let mut report = "# Electron Security Audit\n\n".to_string();
    report += &format!(
        "**Score: {passed}/{} passed** | {failed} failed | {warned} warnings\n\n",
        checks.len()
    );
    for c in &checks {
        let icon = match c.status {
            "PASS" => "[PASS]",
            "FAIL" => "[FAIL]",
            _ => "[WARN]",
        };
        report += &format!("## {icon} #{}: {}\n\n{}\n\n", c.id, c.name, c.detail);
    }
    if failed > 0 {
        report += &format!(
            "---\n\n**Action required:** {failed} check(s) failed. Address FAIL items before shipping to production.\n"
        );
    }
    report += "\n---\n\n**Items not covered by static analysis:** session permission request handling and Electron fuse configuration require runtime / packaging context. Use `electron_configure_fuses` to generate a fuses config and review `session.setPermissionRequestHandler` in the official security tutorial.\n";
    report
}

struct Fuses {
    run_as_node: bool,
    cookie_encryption: bool,
    node_options: bool,
    node_cli_inspect: bool,
    embedded_asar_integrity: bool,
    only_load_app_from_asar: bool,
    load_browser_process_specific_v8_snapshot: bool,
    grant_file_protocol_extra_privileges: bool,
}

const RECOMMENDED_FUSES: Fuses = Fuses {
    run_as_node: false,
    cookie_encryption: true,
    node_options: false,
    node_cli_inspect: false,
    embedded_asar_integrity: true,
    only_load_app_from_asar: true,
    load_browser_process_specific_v8_snapshot: false,
    grant_file_protocol_extra_privileges: false,
};

pub fn configure_fuses(input: Args) -> String {
    let level = input.str("level").unwrap_or("undefined");
    // "strict" and "recommended" are currently the same set.
    let f = match input.obj("customFuses") {
        Some(c) if level == "custom" => {
            let d = RECOMMENDED_FUSES;
            Fuses {
                run_as_node: c.bool("runAsNode").unwrap_or(d.run_as_node),
                cookie_encryption: c.bool("cookieEncryption").unwrap_or(d.cookie_encryption),
                node_options: c.bool("nodeOptions").unwrap_or(d.node_options),
                node_cli_inspect: c.bool("nodeCliInspect").unwrap_or(d.node_cli_inspect),
                embedded_asar_integrity: c
                    .bool("embeddedAsarIntegrity")
                    .unwrap_or(d.embedded_asar_integrity),
                only_load_app_from_asar: c
                    .bool("onlyLoadAppFromAsar")
                    .unwrap_or(d.only_load_app_from_asar),
                load_browser_process_specific_v8_snapshot: c
                    .bool("loadBrowserProcessSpecificV8Snapshot")
                    .unwrap_or(d.load_browser_process_specific_v8_snapshot),
                grant_file_protocol_extra_privileges: c
                    .bool("grantFileProtocolExtraPrivileges")
                    .unwrap_or(d.grant_file_protocol_extra_privileges),
            }
        }
        _ => RECOMMENDED_FUSES,
    };

    let options = |indent: &str| {
        [
            ("RunAsNode", f.run_as_node),
            ("EnableCookieEncryption", f.cookie_encryption),
            ("EnableNodeOptionsEnvironmentVariable", f.node_options),
            ("EnableNodeCliInspectArguments", f.node_cli_inspect),
            (
                "EnableEmbeddedAsarIntegrityValidation",
                f.embedded_asar_integrity,
            ),
            ("OnlyLoadAppFromAsar", f.only_load_app_from_asar),
            (
                "LoadBrowserProcessSpecificV8Snapshot",
                f.load_browser_process_specific_v8_snapshot,
            ),
            (
                "GrantFileProtocolExtraPrivileges",
                f.grant_file_protocol_extra_privileges,
            ),
        ]
        .iter()
        .map(|(k, v)| format!("{indent}[FuseV1Options.{k}]: {v},"))
        .collect::<Vec<_>>()
        .join("\n")
    };

    let code = format!(
        r#"// forge.config.ts (Electron Forge)
import {{ FusesPlugin }} from "@electron-forge/plugin-fuses";
import {{ FuseV1Options, FuseVersion }} from "@electron/fuses";

export default {{
  // ... other forge config
  plugins: [
    new FusesPlugin({{
      version: FuseVersion.V1,
{}
    }}),
  ],
}};"#,
        options("      ")
    );

    let standalone = format!(
        r#"// Standalone usage (without Electron Forge)
// Run after packaging: npx @electron/fuses read --app /path/to/your/app
// Or programmatically:

import {{ flipFuses, FuseV1Options, FuseVersion }} from "@electron/fuses";

await flipFuses(
  "/path/to/packaged/app",
  {{
    version: FuseVersion.V1,
{}
  }}
);"#,
        options("    ")
    );

    let row = |name: &str, v: bool, on: &str, off: &str| {
        format!("| {name} | {v} | {} |", if v { on } else { off })
    };
    let explanations = [
        "| Fuse | Value | Effect |".to_string(),
        "|------|-------|--------|".to_string(),
        row(
            "RunAsNode",
            f.run_as_node,
            "ELECTRON_RUN_AS_NODE env var is allowed -- app can be used as a Node.js runtime",
            "Blocks ELECTRON_RUN_AS_NODE -- prevents hijacking your app binary as a Node.js runtime",
        ),
        row(
            "CookieEncryption",
            f.cookie_encryption,
            "Cookies encrypted at rest using OS keychain",
            "Cookies stored in plaintext",
        ),
        row(
            "NodeOptions",
            f.node_options,
            "NODE_OPTIONS env var is allowed -- could inject code via --require",
            "Blocks NODE_OPTIONS -- prevents code injection via environment",
        ),
        row(
            "NodeCliInspect",
            f.node_cli_inspect,
            "--inspect flag is allowed -- enables remote debugging",
            "Blocks --inspect -- prevents remote debugging in production",
        ),
        row(
            "EmbeddedAsarIntegrity",
            f.embedded_asar_integrity,
            "ASAR archive integrity is validated at runtime",
            "No ASAR integrity validation",
        ),
        row(
            "OnlyLoadAppFromAsar",
            f.only_load_app_from_asar,
            "App can only be loaded from ASAR -- prevents side-loading code",
            "App can be loaded from loose files",
        ),
        row(
            "LoadBrowserProcessSpecificV8Snapshot",
            f.load_browser_process_specific_v8_snapshot,
            "Uses browser-specific V8 snapshot",
            "Uses standard V8 snapshot",
        ),
        row(
            "GrantFileProtocolExtraPrivileges",
            f.grant_file_protocol_extra_privileges,
            "file:// protocol has extra privileges (fetch, service workers, etc.)",
            "file:// protocol has restricted privileges -- more secure",
        ),
    ];

    let install = r"## Installation

```bash
# With Electron Forge
npm install --save-dev @electron-forge/plugin-fuses @electron/fuses

# Standalone
npm install --save-dev @electron/fuses
```";

    format!(
        "# Electron Fuses Configuration ({level})\n\n{}\n\n{install}\n\n## Electron Forge Integration\n\n```typescript\n{code}\n```\n\n## Standalone Usage\n\n```typescript\n{standalone}\n```\n\n## Important Notes\n\n- Fuses are flipped at **package time**, not runtime. They modify the Electron binary itself.\n- Once a fuse is flipped, end users cannot change it back.\n- Always test your packaged app after flipping fuses -- some functionality may break if your app depends on disabled features.\n- Use `npx @electron/fuses read --app /path/to/app` to verify fuse state in a packaged build.",
        explanations.join("\n")
    )
}

fn str_list<'a>(input: Args<'a>, k: &str) -> Vec<&'a str> {
    input
        .arr(k)
        .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default()
}

pub fn configure_csp(input: Args) -> String {
    let bundler = input.str_or("bundler", "vite");
    let mut connect_src = vec!["'self'"];
    connect_src.extend(str_list(input, "externalConnections"));
    let mut img_src = vec!["'self'", "data:"];
    img_src.extend(str_list(input, "externalImages"));
    let needs_eval = input.bool("needsEval") == Some(true);
    let needs_inline_styles = input.bool("needsInlineStyles");

    let mut script_src = "'self'".to_string();
    let mut style_src = "'self'".to_string();
    if needs_eval {
        script_src += " 'unsafe-eval'";
    }
    if needs_inline_styles == Some(true) {
        style_src += " 'unsafe-inline'";
    }

    let policy = |script: &str, style: &str, connect: &[&str]| {
        [
            "default-src 'self'".to_string(),
            format!("script-src {script}"),
            format!("style-src {style}"),
            format!("img-src {}", img_src.join(" ")),
            "font-src 'self' data:".to_string(),
            format!("connect-src {}", connect.join(" ")),
            "media-src 'self'".to_string(),
            "object-src 'none'".to_string(),
            "base-uri 'self'".to_string(),
            "form-action 'self'".to_string(),
            "frame-ancestors 'none'".to_string(),
        ]
        .join("; ")
    };
    let prod_csp = policy(&script_src, &style_src, &connect_src);

    // Dev CSP: HMR needs WebSocket connections plus inline scripts (Vite) or
    // eval (webpack).
    let mut dev_connect = connect_src.clone();
    let mut dev_script = script_src.clone();
    if bundler == "vite" {
        dev_connect.push("ws://localhost:*");
        dev_script += " 'unsafe-inline'";
    } else if bundler == "webpack" {
        dev_connect.push("ws://localhost:*");
        dev_script += " 'unsafe-eval'";
    }
    // HMR-injected style tags need 'unsafe-inline' under Vite and webpack;
    // otherwise honor an explicit needsInlineStyles: false.
    let bundler_needs_inline = bundler == "vite" || bundler == "webpack";
    let dev_style_needs_inline = needs_inline_styles != Some(false) || bundler_needs_inline;
    let dev_style = if dev_style_needs_inline && !style_src.contains("'unsafe-inline'") {
        format!("{style_src} 'unsafe-inline'")
    } else {
        style_src.clone()
    };
    let dev_csp = policy(&dev_script, &dev_style, &dev_connect);

    let meta_tag = format!(
        "<!-- index.html -->\n<meta http-equiv=\"Content-Security-Policy\" content=\"{prod_csp}\">"
    );

    let session_code = format!(
        r#"// main process -- set CSP via session headers (recommended)
import {{ session }} from "electron";

const isDev = !app.isPackaged;

const CSP = isDev
  ? {}
  : {};

app.whenReady().then(() => {{
  session.defaultSession.webRequest.onHeadersReceived((details, callback) => {{
    callback({{
      responseHeaders: {{
        ...details.responseHeaders,
        "Content-Security-Policy": [CSP],
      }},
    }});
  }});
}});"#,
        js::json_str(&dev_csp),
        js::json_str(&prod_csp)
    );

    let dev_note = match bundler {
        "vite" => {
            "Dev CSP allows inline scripts for Vite HMR and WebSocket connections for hot reload."
        }
        "webpack" => {
            "Dev CSP allows unsafe-eval for webpack HMR and WebSocket connections for hot reload."
        }
        _ => "",
    };

    let mut sections = vec![
        "# Content Security Policy for Electron\n".to_string(),
        format!("## Option 1: Meta Tag (simple)\n\n```html\n{meta_tag}\n```"),
        format!(
            "## Option 2: Session Headers (recommended)\n\n```typescript\n{session_code}\n```\n\nThe session approach is preferred because:\n- It applies to all navigations and subframes\n- It can differentiate between dev and production\n- It can't be removed by modifying HTML"
        ),
        format!("## Production CSP\n\n```\n{prod_csp}\n```"),
        format!("## Development CSP\n\n```\n{dev_csp}\n```\n\n{dev_note}"),
    ];
    if needs_eval {
        sections.push("## Warning: unsafe-eval\n\nYour CSP includes `'unsafe-eval'`. This weakens XSS protection. Common reasons:\n- Vue template compiler (use pre-compiled templates instead)\n- Legacy eval-based code (refactor to alternatives)\n\nConsider removing this if possible.".into());
    }
    sections.join("\n\n")
}

struct LintFinding {
    severity: &'static str,
    pattern: &'static str,
    detail: &'static str,
    fix: &'static str,
}

fn severity_rank(s: &str) -> u8 {
    match s {
        "CRITICAL" => 0,
        "HIGH" => 1,
        "MEDIUM" => 2,
        "LOW" => 3,
        _ => 4,
    }
}

pub fn lint_security(input: Args) -> String {
    let file_type = input.str_or("fileType", "main");
    let raw = input.str("code").unwrap_or("");
    // Strings are kept where a check needs a module or channel name; the
    // eval / innerHTML checks use the string-free version.
    let code = strip_comments(raw);
    let code_no_strings = strip_comments_and_strings(raw);
    let mut findings: Vec<LintFinding> = Vec::new();
    let constructs_window = || js::test(r"new\s+(?:BrowserWindow|BaseWindow)\s*\(", "", &code);

    if js::test(r"\beval\s*\(", "", &code_no_strings) {
        findings.push(LintFinding {
            severity: "HIGH",
            pattern: "eval() usage",
            detail: "eval() executes arbitrary code. If the input is user-controlled, this is a code injection vulnerability.",
            fix: "Replace eval() with JSON.parse() for data, or Function() for computed code (if absolutely necessary).",
        });
    }

    if js::test(r"\.innerHTML\s*=", "", &code_no_strings)
        || code_no_strings.contains("dangerouslySetInnerHTML")
    {
        findings.push(LintFinding {
            severity: "HIGH",
            pattern: "innerHTML / dangerouslySetInnerHTML",
            detail: "Setting innerHTML with user-controlled data enables XSS attacks in Electron, which can be more severe than in browsers due to Node.js access.",
            fix: "Use textContent for text, or sanitize HTML with DOMPurify before insertion.",
        });
    }

    if file_type == "main" {
        if !unsafe_open_external_call_sites(&code).is_empty() {
            findings.push(LintFinding {
                severity: "HIGH",
                pattern: "shell.openExternal without URL validation",
                detail: "shell.openExternal can execute arbitrary commands via protocol handlers (file://, smb://, etc.). If the URL is derived from user input or renderer messages, it must be validated.",
                fix: "Validate protocol before opening:\n```typescript\nconst url = new URL(untrustedInput);\nif (url.protocol === \"https:\" || url.protocol === \"http:\") {\n  shell.openExternal(url.toString());\n}\n```",
            });
        }
        if constructs_window() && !code.contains("will-navigate") {
            findings.push(LintFinding {
                severity: "MEDIUM",
                pattern: "No will-navigate handler",
                detail: "Without a will-navigate handler, the BrowserWindow can be navigated to any URL, including external sites that could exploit nodeIntegration or other permissions.",
                fix: "Add a will-navigate handler to restrict navigation:\n```typescript\nwin.webContents.on(\"will-navigate\", (event, url) => {\n  const parsedUrl = new URL(url);\n  if (parsedUrl.origin !== \"https://your-app.com\") {\n    event.preventDefault();\n  }\n});\n```",
            });
        }
        if constructs_window() && !code.contains("setWindowOpenHandler") {
            findings.push(LintFinding {
                severity: "MEDIUM",
                pattern: "No setWindowOpenHandler",
                detail: "Without setWindowOpenHandler, window.open() in the renderer creates new windows with the parent's webPreferences, potentially including elevated permissions.",
                fix: "Add setWindowOpenHandler to control new window creation:\n```typescript\nwin.webContents.setWindowOpenHandler(({ url }) => {\n  // Open external URLs in the system browser\n  if (url.startsWith(\"https://\")) {\n    shell.openExternal(url);\n  }\n  return { action: \"deny\" };\n});\n```",
            });
        }
        if code.contains("@electron/remote") {
            findings.push(LintFinding {
                severity: "MEDIUM",
                pattern: "@electron/remote usage",
                detail: "@electron/remote proxies main process objects to the renderer, crossing the security boundary. It has known issues with prototype pollution and garbage collection.",
                fix: "Migrate to explicit IPC: use ipcMain.handle() + ipcRenderer.invoke() through a preload bridge.",
            });
        }
    }

    if file_type == "renderer" {
        if js::test(r#"require\s*\(\s*['"]electron['"]\s*\)"#, "", &code)
            || js::test(r#"from\s+['"]electron['"]"#, "", &code)
        {
            findings.push(LintFinding {
                severity: "CRITICAL",
                pattern: "Direct electron import in renderer",
                detail: "Importing electron directly in the renderer requires nodeIntegration (a security risk). Use the preload bridge instead.",
                fix: "Access Electron features through window.electronAPI (exposed by the preload script).",
            });
        }
        if js::test(
            r#"require\s*\(\s*['"](?:child_process|fs|os|path|crypto|net|http|https)['"]\s*\)"#,
            "",
            &code,
        ) {
            findings.push(LintFinding {
                severity: "CRITICAL",
                pattern: "Node.js module import in renderer",
                detail: "Importing Node.js modules in the renderer requires nodeIntegration. These operations should be handled in the main process and accessed via IPC.",
                fix: "Move this logic to the main process and expose it through a preload bridge.",
            });
        }
    }

    if file_type == "preload"
        && js::test(
            r"contextBridge\.exposeInMainWorld\s*\([^,]+,\s*require\s*\(",
            "",
            &code,
        )
    {
        findings.push(LintFinding {
            severity: "CRITICAL",
            pattern: "Entire module exposed through contextBridge",
            detail: "Exposing a full module (like electron) through contextBridge gives the renderer unrestricted access to that module's API surface.",
            fix: "Expose only specific, wrapped functions that hardcode the channel name and validate arguments.",
        });
    }

    // This lint checks only full-module exposure in preload code; point at
    // electron_audit_ipc_security so CLEAN is not read as a full review.
    let preload_footer = if file_type == "preload" {
        "\n\n---\n\n**Preload coverage note:** this lint only checks for full-module exposure via `contextBridge`. For comprehensive preload analysis (raw `ipcRenderer` exposure, missing sender validation, listener leaks, direct `window.*` assignment), run `electron_audit_ipc_security` with the same preload code."
    } else {
        ""
    };

    if findings.is_empty() {
        return format!(
            "# Security Lint: CLEAN\n\nNo security issues detected in {file_type} process code.\n\nNote: This is a static pattern analysis. It cannot detect all security issues -- always review the full application context and follow Electron's security checklist.{preload_footer}"
        );
    }

    findings.sort_by_key(|f| severity_rank(f.severity));
    let headline = if findings[0].severity == "CRITICAL" {
        "CRITICAL ISSUES"
    } else {
        "ISSUES FOUND"
    };
    let mut report = format!("# Security Lint: {headline}\n\n");
    report += &format!(
        "Found {} issue(s) in {file_type} process code.\n\n",
        findings.len()
    );
    for (i, f) in findings.iter().enumerate() {
        report += &format!(
            "## {}. [{}] {}\n\n{}\n\n### Fix\n\n{}\n\n",
            i + 1,
            f.severity,
            f.pattern,
            f.detail,
            f.fix
        );
    }
    report + preload_footer
}

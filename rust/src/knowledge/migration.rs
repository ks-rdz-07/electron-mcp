//! `electron_migrate_version` and `electron_check_deprecated_apis`.
//!
//! `DEPRECATED_APIS` intentionally keeps entries deprecated before the
//! supported range (28): `electron_check_deprecated_apis` reports any match
//! regardless of version, while `electron_migrate_version` only looks at the
//! v28..v45 range.

use super::js::{self, Args};
use super::{ELECTRON_STABLE, SOURCE_RELEASES};

pub fn migrate_version(input: Args) -> String {
    let current = input.num("currentVersion").unwrap_or(0.0) as i64;
    let target = input.num("targetVersion").unwrap_or(0.0) as i64;
    if current >= target {
        return "Target version must be higher than current version.".into();
    }

    let mut sections: Vec<String> =
        vec![format!("# Electron Migration: v{current} -> v{target}\n")];
    let mut total_changes = 0;
    let mut medium_or_high = 0;

    for v in current + 1..=target {
        let Some((_, changes)) = BREAKING_CHANGES.iter().find(|(k, _)| *k == v) else {
            continue;
        };
        if changes.is_empty() {
            continue;
        }
        sections.push(format!("## v{v} Breaking Changes\n"));
        for c in *changes {
            sections.push(format!(
                "### [{}] {}\n\n{}\n",
                c.severity, c.change, c.migration
            ));
            total_changes += 1;
            if c.severity == "MEDIUM" || c.severity == "HIGH" {
                medium_or_high += 1;
            }
        }
    }

    let affected: Vec<&Deprecated> = DEPRECATED_APIS
        .iter()
        .filter(|d| {
            d.removed.is_some_and(|r| r > current && r <= target)
                || (d.deprecated > current && d.deprecated <= target)
        })
        .collect();

    if !affected.is_empty() {
        sections.push("## Deprecated APIs\n".into());
        sections.push("| API | Status | Replacement |".into());
        sections.push("|-----|--------|-------------|".into());
        for d in &affected {
            let status = match d.removed {
                Some(r) if r <= target => format!("Removed in v{r}"),
                _ => format!("Deprecated in v{}", d.deprecated),
            };
            sections.push(format!("| `{}` | {status} | {} |", d.api, d.replacement));
        }
        sections.push(String::new());
    }

    let mut platform: Vec<&str> = Vec::new();
    if current < 33 && target >= 33 {
        platform.push(
            "- macOS 10.15 (Catalina) support dropped in v33 -- minimum is now macOS 11 (Big Sur)",
        );
    }
    if current < 38 && target >= 38 {
        platform.push(
            "- macOS 11 (Big Sur) support dropped in v38 -- minimum is now macOS 12 (Monterey)",
        );
    }
    if current < 44 && target >= 44 {
        platform.push(
            "- macOS 12 (Monterey) support dropped in v44 -- minimum is now macOS 13 (Ventura)",
        );
        platform.push(
            "- Windows 32-bit (ia32) and Linux 32-bit ARM (armv7l) builds no longer published from v44 -- 64-bit targets only",
        );
    }
    if !platform.is_empty() {
        sections.push(format!(
            "## Platform Support Changes\n\n{}\n",
            platform.join("\n")
        ));
    }

    if total_changes == 0 && affected.is_empty() && platform.is_empty() {
        sections.push(
            "No breaking changes recorded for this version range. Check the official Electron release notes for any unlisted changes.\n".into(),
        );
    }

    let tail = if medium_or_high > 0 {
        format!("{medium_or_high} change(s) require significant code updates.")
    } else {
        "Most changes are minor.".into()
    };
    sections.push(format!(
        "---\n\n**Summary:** {total_changes} breaking change(s), {} deprecated API(s), {} platform change(s). {tail}",
        affected.len(),
        platform.len()
    ));
    sections.push(format!(
        "\nAlways check the official release notes: {SOURCE_RELEASES}"
    ));
    sections.join("\n")
}

const DEPRECATED_PATTERNS: &[(&str, &str)] = &[
    (
        r"new\s+BrowserView\s*\(|BrowserView\.fromWebContents|BrowserView\.getAllViews",
        "BrowserView",
    ),
    (r"ipcRenderer\.sendTo\s*\(", "ipcRenderer.sendTo()"),
    (r"\.getPrinters\s*\(\)", "webContents.getPrinters()"),
    (
        r"systemPreferences\.isInvertedColorScheme\s*\(",
        "systemPreferences.isInvertedColorScheme()",
    ),
    (
        r"systemPreferences\.isHighContrastColorScheme\s*\(",
        "systemPreferences.isHighContrastColorScheme()",
    ),
    (
        r"runningUnderARM64Translation",
        "app.runningUnderARM64Translation",
    ),
    (r"session\.loadExtension\s*\(", "session.loadExtension()"),
    (
        r#"require\s*\(\s*['"]@electron\/remote['"]\s*\)"#,
        "@electron/remote",
    ),
    (
        r"setTrafficLightPosition\s*\(|getTrafficLightPosition\s*\(",
        "BrowserWindow.setTrafficLightPosition()",
    ),
    (r#"\.on\s*\(\s*['"]new-window['"]"#, "new-window event"),
    (
        r"clipboard\.(?:readHTML|writeHTML|readImage|writeImage|readRTF|writeRTF|readBookmark|writeBookmark|readBuffer|writeBuffer|readFindText|writeFindText|availableFormats)\s*\(",
        "clipboard format helpers (readHTML, writeImage, readBuffer, availableFormats, ...)",
    ),
    (
        r"createFromNamedImage\s*\([^,()]+,\s*\[",
        "nativeImage.createFromNamedImage(name, hslShiftArray)",
    ),
    (r"\.isUnityRunning\s*\(", "app.isUnityRunning()"),
    (
        r"\.enableHeapProfiling\s*\(",
        "contentTracing.enableHeapProfiling()",
    ),
    (
        r"safeStorage\.(?:isEncryptionAvailable|encryptString|decryptString)\s*\(",
        "safeStorage synchronous methods (isEncryptionAvailable / encryptString / decryptString)",
    ),
];

pub fn check_deprecated_apis(input: Args) -> String {
    // `input.electronVersion || stable`: 0 falls back to the stable version.
    let ver = match input.num("electronVersion") {
        Some(v) if v != 0.0 => v as i64,
        _ => ELECTRON_STABLE,
    };
    let code = input.str("code").unwrap_or("");
    let mut found: Vec<&Deprecated> = Vec::new();

    for &(pattern, api) in DEPRECATED_PATTERNS {
        if js::test(pattern, "", code)
            && let Some(entry) = DEPRECATED_APIS.iter().find(|d| d.api == api)
            // Only report APIs deprecated as of the caller's version.
            && entry.deprecated <= ver
        {
            found.push(entry);
        }
    }

    if found.is_empty() {
        return format!(
            "# Deprecated API Check: CLEAN\n\nNo deprecated Electron APIs found in the code (checked against Electron v{ver})."
        );
    }

    let mut report = format!("# Deprecated API Check: {} ISSUE(S)\n\n", found.len());
    report += "| API | Status | Replacement |\n";
    report += "|-----|--------|-------------|\n";
    let is_removed = |d: &Deprecated| d.removed.is_some_and(|r| r <= ver);
    for f in &found {
        let status = match f.removed {
            Some(r) if is_removed(f) => format!("REMOVED in v{r}"),
            _ => format!("Deprecated since v{}", f.deprecated),
        };
        report += &format!("| `{}` | {status} | {} |\n", f.api, f.replacement);
    }
    let removed_count = found.iter().filter(|f| is_removed(f)).count();
    if removed_count > 0 {
        report += &format!(
            "\n**{removed_count} API(s) have been REMOVED** and will cause runtime errors. These must be fixed before upgrading.\n"
        );
    }
    report
}

pub struct Change {
    pub change: &'static str,
    pub migration: &'static str,
    pub severity: &'static str,
}

pub const BREAKING_CHANGES: &[(i64, &[Change])] = &[
    (
        28,
        &[Change {
            change: "BrowserWindow.setTrafficLightPosition() / getTrafficLightPosition() removed (replaced by setWindowButtonPosition() / getWindowButtonPosition())",
            migration: "Rename method calls from setTrafficLightPosition/getTrafficLightPosition to setWindowButtonPosition/getWindowButtonPosition. The new API accepts `null` to reset to the default position.",
            severity: "MEDIUM",
        }],
    ),
    (
        29,
        &[
            Change {
                change: "webContents.getPrintersAsync() replaces webContents.getPrinters()",
                migration: "Replace synchronous getPrinters() with async getPrintersAsync() and await the result.",
                severity: "LOW",
            },
            Change {
                change: "ipcRenderer.sendTo() removed",
                migration: "Use MessagePort-based communication between renderers instead of ipcRenderer.sendTo().",
                severity: "MEDIUM",
            },
        ],
    ),
    (
        30,
        &[
            Change {
                change: "webContents.backgroundThrottling default changed to true",
                migration: "If your app relies on background processing in renderers, explicitly set backgroundThrottling: false in webPreferences.",
                severity: "LOW",
            },
            Change {
                change: "BrowserView deprecated",
                migration: "Migrate to WebContentsView + BaseWindow. BrowserView is still functional but no longer receiving improvements.",
                severity: "MEDIUM",
            },
        ],
    ),
    (
        31,
        &[Change {
            change: "Extended WebContentsView API",
            migration: "If using BrowserView, now is a good time to migrate to WebContentsView which has feature parity.",
            severity: "LOW",
        }],
    ),
    (
        32,
        &[Change {
            change: "app.runningUnderARM64Translation renamed to app.runningUnderTranslation",
            migration: "Rename any references from runningUnderARM64Translation to runningUnderTranslation.",
            severity: "LOW",
        }],
    ),
    (
        33,
        &[
            Change {
                change: "macOS 10.15 (Catalina) support dropped",
                migration: "Minimum macOS version is now 11.0 (Big Sur). Update your documentation and CI build targets.",
                severity: "MEDIUM",
            },
            Change {
                change: "systemPreferences.isInvertedColorScheme() and systemPreferences.isHighContrastColorScheme() removed",
                migration: "Use nativeTheme.shouldUseInvertedColorScheme and nativeTheme.shouldUseHighContrastColors instead.",
                severity: "LOW",
            },
        ],
    ),
    (
        34,
        &[Change {
            change: "session.setPermissionCheckHandler callback signature changed",
            migration: "Update permission check handlers to use the new signature with additional parameters.",
            severity: "LOW",
        }],
    ),
    (
        35,
        &[Change {
            change: "webRequest filter URLs now strictly validated",
            migration: "Ensure all URL patterns in webRequest filters are valid. Invalid patterns now throw instead of silently failing.",
            severity: "LOW",
        }],
    ),
    (
        36,
        &[Change {
            change: "File drag events require explicit permission",
            migration: "Add webContents.startDrag() calls with proper file paths and icons for file drag operations.",
            severity: "LOW",
        }],
    ),
    (
        37,
        &[Change {
            change: "session.loadExtension() moved to session.extensions.loadExtension()",
            migration: "Update extension loading calls from session.loadExtension() to session.extensions.loadExtension().",
            severity: "LOW",
        }],
    ),
    (
        38,
        &[Change {
            change: "macOS 11 (Big Sur) support dropped",
            migration: "Minimum macOS version is now 12.0 (Monterey). Update build targets and documentation.",
            severity: "MEDIUM",
        }],
    ),
    (
        39,
        &[Change {
            change: "Popup windows (window.open) are always resizable regardless of parent config",
            migration: "If you need non-resizable popups, use setWindowOpenHandler to create custom BrowserWindows instead of window.open().",
            severity: "LOW",
        }],
    ),
    (
        40,
        &[Change {
            change: "Renderer-process clipboard access deprecated (will be removed in a future version)",
            migration: "Move clipboard operations to the main process and expose them via IPC through the preload bridge. Continued use in the renderer emits deprecation warnings and may break in a future major.",
            severity: "MEDIUM",
        }],
    ),
    (
        41,
        &[
            Change {
                change: "WebContentsView fully replaces BrowserView (BrowserView may be removed in future)",
                migration: "If still using BrowserView, migrate to WebContentsView now. The API is stable and feature-complete.",
                severity: "MEDIUM",
            },
            Change {
                change: "PDFs no longer create a separate guest WebContents (rendered in-process via out-of-process iframes)",
                migration: "Code that detected PDF resources through an extra WebContents must walk the frame tree (WebFrameMain) instead.",
                severity: "LOW",
            },
            Change {
                change: "Cookie 'changed' event causes updated: a new cookie is 'inserted'; identical overwrites are 'inserted-no-change-overwrite'; attribute-only updates are 'inserted-no-value-change-overwrite'",
                migration: "Update cookies.on('changed') handlers that switch on `cause` -- a set cookie no longer reports 'explicit' (deletion still does).",
                severity: "LOW",
            },
        ],
    ),
    (
        42,
        &[
            Change {
                change: "macOS notifications use the UNNotification API, which requires a code-signed app",
                migration: "Code-sign the app (including dev builds you test notifications with). Unsigned apps get a 'failed' event on the Notification object instead of a shown notification.",
                severity: "MEDIUM",
            },
            Change {
                change: "Offscreen rendering defaults to a device scale factor of 1.0 (was the primary display's scale factor)",
                migration: "Set webPreferences.offscreen.deviceScaleFactor explicitly (e.g. screen.getPrimaryDisplay().scaleFactor) to keep the old frame size.",
                severity: "LOW",
            },
            Change {
                change: "The electron npm package no longer downloads its binary in a postinstall script; it downloads on first run of its bin, and ELECTRON_SKIP_BINARY_DOWNLOAD is no longer supported",
                migration: "CI that installs with --ignore-scripts now works; pre-fetch with `npx install-electron --no` where the first run must not hit the network. Replace `npm install --platform=... / --arch=...` with ELECTRON_INSTALL_PLATFORM / ELECTRON_INSTALL_ARCH on the first electron run. Drop ELECTRON_SKIP_BINARY_DOWNLOAD.",
                severity: "MEDIUM",
            },
            Change {
                change: "session.clearStorageData(options): the options.quotas object is removed (removed upstream in Chromium)",
                migration: "Remove `quotas` from clearStorageData() calls.",
                severity: "LOW",
            },
        ],
    ),
    (
        43,
        &[
            Change {
                change: "Frameless windows default to rounded corners on Linux (roundedCorners now supported there, default true)",
                migration: "Pass roundedCorners: false to keep square corners on Linux.",
                severity: "LOW",
            },
            Change {
                change: "Window Controls Overlay follows the native title bar layout on Linux (controls may sit left, right or both)",
                migration: "Constrain title bar content with env(titlebar-area-x, 0px) and env(titlebar-area-width, 100%) instead of assuming controls on the right.",
                severity: "LOW",
            },
            Change {
                change: "NativeImage.toBitmap() / getBitmap() normalize pixel data to sRGB by default",
                migration: "Pass the image's original color space in the `colorSpace` option to keep raw pixel values (e.g. Display P3 images on macOS).",
                severity: "LOW",
            },
            Change {
                change: "chrome.scripting.insertCSS() / removeCSS() also reach fallback frames (about:blank, data:) the extension can access",
                migration: "Narrow injection targets, frame IDs or match patterns if you relied on those frames being skipped.",
                severity: "LOW",
            },
            Change {
                change: "dialog.showOpenDialog / showSaveDialog (and the Sync variants) default defaultPath to the Downloads folder; the OS no longer restores the last-used directory",
                migration: "Track the last-used directory yourself and pass it as defaultPath.",
                severity: "LOW",
            },
            Change {
                change: "The showHiddenFiles dialog property is removed on Linux (still honoured on macOS and Windows)",
                migration: "Drop the Linux expectation; GTK leaves showing hidden files to the user.",
                severity: "LOW",
            },
        ],
    ),
    (
        44,
        &[
            Change {
                change: "macOS 12 (Monterey) support dropped",
                migration: "Minimum macOS version is now 13 (Ventura). Update build targets and documentation.",
                severity: "MEDIUM",
            },
            Change {
                change: "Windows 32-bit (ia32) and Linux 32-bit ARM (armv7l) builds are no longer published",
                migration: "Remove ia32 / armv7l targets from electron-builder / Forge / packager configs; ship x64 and arm64 only. v43 keeps them until its end of life in January 2027.",
                severity: "MEDIUM",
            },
            Change {
                change: "The clipboard module is removed from renderer processes (deprecated in v40)",
                migration: "Use navigator.clipboard in the renderer, or expose narrow clipboard helpers from the preload via contextBridge (never the whole module to untrusted content).",
                severity: "HIGH",
            },
            Change {
                change: "clipboard rearchitected to the W3C Clipboard API: read / write / readText / writeText / has return Promises, has() takes a MIME type, and the format-specific helpers (readHTML, writeImage, readBuffer, readBookmark, availableFormats, ...) and the `type` parameter are removed",
                migration: "Await every clipboard call. Replace format helpers with clipboard.read() / write([new ClipboardItem({ [mime]: payload })]) using MIME types (text/html, image/*, text/rtf) or the electron application/* custom formats; use clipboard.selection.* for the Linux selection clipboard.",
                severity: "HIGH",
            },
            Change {
                change: "app 'select-client-certificate' also fires for net-module and utility-process requests, with webContents === null",
                migration: "Null-check webContents in the handler. Unhandled, the first matching platform certificate is now used for net requests; call callback() with no argument to continue without one.",
                severity: "LOW",
            },
            Change {
                change: "ANGLE is statically linked; libEGL / libGLESv2 are no longer shipped",
                migration: "Stop replacing or bundling your own ANGLE libraries; they are no longer loaded.",
                severity: "LOW",
            },
            Change {
                change: "net.request rejects Sec-Fetch-Dest document / frame / iframe / fencedframe unless Sec-Fetch-Mode is navigate",
                migration: "Set Sec-Fetch-Mode: navigate alongside those Sec-Fetch-Dest values.",
                severity: "LOW",
            },
            Change {
                change: "Unity desktop support removed on Linux: app.isUnityRunning() is gone",
                migration: "Remove app.isUnityRunning() calls; badge counts and progress bars no longer do anything on Linux.",
                severity: "LOW",
            },
            Change {
                change: "app.setLoginItemSettings() drops openAsHidden; getLoginItemSettings() drops openAsHidden, wasOpenedAsHidden and restoreState",
                migration: "Remove those fields; they only worked on macOS 12 and below.",
                severity: "LOW",
            },
        ],
    ),
    (
        45,
        &[
            Change {
                change: "Sandboxed preload scripts lose the events / timers / url require shims and the Buffer, setImmediate and clearImmediate globals",
                migration: "Use EventTarget, setTimeout / queueMicrotask, URL / URLSearchParams, and Uint8Array / TextEncoder / atob instead, or bundle the polyfill into the preload. require() in a sandboxed preload now only loads electron (and electron/renderer, electron/common). Preloads with sandbox: false are unaffected.",
                severity: "HIGH",
            },
            Change {
                change: "ipcRenderer, webFrame and process in sandboxed preloads use a native EventEmitter; the static events helpers (once, listenerCount, init) are not provided",
                migration: "Instance methods are unchanged. Replace events.once(emitter, name) with a Promise around emitter.once().",
                severity: "LOW",
            },
            Change {
                change: "window.open() children of unsandboxed windows run in their own sandboxed process with no opener (window.open() returns null, window.opener is null)",
                migration: "If the child must script its opener, opt in from setWindowOpenHandler (overrideBrowserWindowOptions with sandbox: false or nodeIntegration: true); otherwise talk to it over IPC or MessagePorts.",
                severity: "MEDIUM",
            },
            Change {
                change: "Screen, window and tab capture requests reach setPermissionRequestHandler as 'display-capture' (not 'media'); the display-capture Permissions-Policy now also applies to chromeMediaSource getUserMedia calls",
                migration: "Grant 'display-capture' in permission handlers that only granted 'media', and add allow=\"display-capture\" to cross-origin iframes that capture the screen.",
                severity: "MEDIUM",
            },
            Change {
                change: "getUserMedia with chromeMediaSource: 'desktop' rejects WebContents source ids ('Invalid state')",
                migration: "Capture a WebContents with chromeMediaSource: 'tab' and webContents.getMediaSourceId(), or use session.setDisplayMediaRequestHandler.",
                severity: "LOW",
            },
            Change {
                change: "Workers created by subframes get Node.js integration only when that frame has it (nodeIntegrationInSubFrames); also backported to 44.3.0, 43.7.0, 42.11.3",
                migration: "Create Node-integrated workers from the main frame, or enable nodeIntegrationInSubFrames deliberately.",
                severity: "LOW",
            },
            Change {
                change: "Preload scripts run in chrome-extension:// frames only when top-level or hosted by DevTools; also backported to 44.3.0, 43.7.0, 42.11.3",
                migration: "Extension frames embedded in ordinary pages now follow nodeIntegrationInSubFrames like any other subframe.",
                severity: "LOW",
            },
            Change {
                change: "contentTracing.enableHeapProfiling() removed, and contentTracing recordings are always Perfetto protobuf (no JSON)",
                migration: "Pass nativeHeapProfiling to contentTracing.startRecording() instead. Open traces in ui.perfetto.dev, or convert with Perfetto's traceconv if you need JSON.",
                severity: "LOW",
            },
            Change {
                change: "fs.open on a file inside an ASAR archive returns a descriptor only Node's fs can read; writable flags fail with EACCES",
                migration: "Do not pass ASAR file descriptors to native addons, child_process stdio, net.Socket or http2 respondWithFD -- unpack those files (asarUnpack) instead.",
                severity: "LOW",
            },
            Change {
                change: "document.requestStorageAccessFor is disabled by default (Chromium is removing it)",
                migration: "Temporarily restore with webPreferences.enableBlinkFeatures: 'RequestStorageAccessFor'; plan to drop it.",
                severity: "LOW",
            },
        ],
    ),
];

pub struct Deprecated {
    pub api: &'static str,
    pub deprecated: i64,
    pub removed: Option<i64>,
    pub replacement: &'static str,
}

pub const DEPRECATED_APIS: &[Deprecated] = &[
    Deprecated {
        api: "BrowserView",
        deprecated: 30,
        removed: None,
        replacement: "WebContentsView + BaseWindow",
    },
    Deprecated {
        api: "ipcRenderer.sendTo()",
        deprecated: 28,
        removed: Some(29),
        replacement: "MessagePort / MessageChannelMain",
    },
    Deprecated {
        api: "webContents.getPrinters()",
        deprecated: 28,
        removed: Some(29),
        replacement: "webContents.getPrintersAsync()",
    },
    Deprecated {
        api: "systemPreferences.isInvertedColorScheme()",
        deprecated: 32,
        removed: Some(33),
        replacement: "nativeTheme.shouldUseInvertedColorScheme",
    },
    Deprecated {
        api: "systemPreferences.isHighContrastColorScheme()",
        deprecated: 32,
        removed: Some(33),
        replacement: "nativeTheme.shouldUseHighContrastColors",
    },
    Deprecated {
        api: "app.runningUnderARM64Translation",
        deprecated: 31,
        removed: Some(32),
        replacement: "app.runningUnderTranslation",
    },
    Deprecated {
        api: "session.loadExtension()",
        deprecated: 36,
        removed: Some(37),
        replacement: "session.extensions.loadExtension()",
    },
    Deprecated {
        api: "clipboard (renderer process)",
        deprecated: 40,
        removed: Some(44),
        replacement: "navigator.clipboard, or a narrow contextBridge helper backed by the main-process clipboard",
    },
    Deprecated {
        api: "clipboard format helpers (readHTML, writeImage, readBuffer, availableFormats, ...)",
        deprecated: 44,
        removed: Some(44),
        replacement: "await clipboard.read() / clipboard.write([new ClipboardItem({ [mime]: payload })])",
    },
    Deprecated {
        api: "nativeImage.createFromNamedImage(name, hslShiftArray)",
        deprecated: 42,
        removed: None,
        replacement: "nativeImage.createFromNamedImage(name, { hslShift: [...] })",
    },
    Deprecated {
        api: "app.isUnityRunning()",
        deprecated: 44,
        removed: Some(44),
        replacement: "None (Unity support removed on Linux)",
    },
    Deprecated {
        api: "contentTracing.enableHeapProfiling()",
        deprecated: 45,
        removed: Some(45),
        replacement: "contentTracing.startRecording({ nativeHeapProfiling: { ... } })",
    },
    Deprecated {
        api: "safeStorage synchronous methods (isEncryptionAvailable / encryptString / decryptString)",
        deprecated: 45,
        removed: None,
        replacement: "The async safeStorage methods (e.g. decryptStringAsync()); removal is planned for Electron 46",
    },
    Deprecated {
        api: "@electron/remote",
        deprecated: 14,
        removed: None,
        replacement: "Explicit IPC via ipcMain.handle() + ipcRenderer.invoke()",
    },
    Deprecated {
        api: "BrowserWindow.setTrafficLightPosition()",
        deprecated: 27,
        removed: Some(28),
        replacement: "BrowserWindow.setWindowButtonPosition()",
    },
    Deprecated {
        api: "new-window event",
        deprecated: 24,
        removed: None,
        replacement: "webContents.setWindowOpenHandler()",
    },
];

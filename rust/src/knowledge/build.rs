//! `electron_diagnose_build_error`, `electron_configure_auto_update`,
//! `electron_configure_deep_linking` and `electron_scaffold_project`.

use super::js::{self, Args};

struct Diagnosis {
    problem: &'static str,
    cause: &'static str,
    fix: &'static str,
}

pub fn diagnose_build_error(input: Args) -> String {
    let output = input.str("errorOutput").unwrap_or("");
    let platform = input.str("platform").unwrap_or("unknown");
    let build_tool = input.str("buildTool").unwrap_or("unknown");
    // "unknown" falls back to detection from the output.
    let include_mac = platform == "unknown" || platform == "darwin";
    let include_win = platform == "unknown" || platform == "win32";
    let mut diagnoses: Vec<Diagnosis> = Vec::new();

    // Code signing errors
    if js::test(
        r"code\s*sign|codesign|sign.*fail|ERR_ELECTRON_BUILDER_CANNOT_EXECUTE|notarize|notarization",
        "i",
        output,
    ) {
        if include_mac
            && js::test(
                r"identity.*not\s*found|no\s*signing\s*identity|errSecInternalComponent",
                "i",
                output,
            )
        {
            diagnoses.push(Diagnosis {
                problem: "macOS code signing identity not found",
                cause: "The signing certificate is not installed in your Keychain, or the identity name doesn't match. This happens when building on CI without importing certificates.",
                fix: r#"1. List available identities: `security find-identity -v -p codesigning`
2. Set the identity in your config:
   ```json
   // electron-builder
   "mac": { "identity": "Developer ID Application: Your Name (TEAMID)" }
   ```
3. For CI: import the .p12 certificate into a temporary keychain before building."#,
            });
        }

        if include_mac && js::test(r"notariz|staple|altool|notarytool", "i", output) {
            diagnoses.push(Diagnosis {
                problem: "macOS notarization failed",
                cause: "Apple notarization requires: (1) a valid Developer ID certificate, (2) hardened runtime enabled, (3) no unsigned nested code, (4) valid Apple ID credentials.",
                fix: r#"1. Enable hardened runtime in your forge/builder config:
   ```json
   "mac": {
     "hardenedRuntime": true,
     "gatekeeperAssess": false,
     "entitlements": "entitlements.plist",
     "entitlementsInherit": "entitlements.plist"
   }
   ```
2. Use notarytool (replaces altool):
   ```bash
   xcrun notarytool submit app.zip --apple-id "you@example.com" --team-id "TEAMID" --password "@keychain:AC_PASSWORD"
   ```
3. Check the notarization log for specific rejection reasons."#,
            });
        }

        if include_win
            && js::test(
                r"signtool|windows.*sign|authenticode|Azure.*Sign",
                "i",
                output,
            )
        {
            diagnoses.push(Diagnosis {
                problem: "Windows code signing failed",
                cause: "Windows code signing requires a valid certificate (.pfx file or Azure Trusted Signing). Common issues: expired certificate, wrong password, missing signtool.exe.",
                fix: r#"1. For local .pfx signing, set environment variables:
   ```
   CSC_LINK=/path/to/cert.pfx
   CSC_KEY_PASSWORD=your-password
   ```
2. For Azure Trusted Signing, configure in electron-builder:
   ```json
   "win": {
     "azureSignOptions": {
       "endpoint": "https://eus.codesigning.azure.net",
       "certificateProfileName": "your-profile"
     }
   }
   ```"#,
            });
        }
    }

    // Native module rebuild errors
    if js::test(
        r"node-gyp|rebuild|native.*module|\.node.*file|prebuild|node-pre-gyp|electron-rebuild|@electron\/rebuild",
        "i",
        output,
    ) {
        if js::test(
            r"gyp ERR|node-gyp|MSBuild|visual\s*studio|python",
            "i",
            output,
        ) {
            diagnoses.push(Diagnosis {
                problem: "Native module build tool missing",
                cause: "Native Node.js modules require compilation tools: Python 3, and a C++ compiler (Visual Studio Build Tools on Windows, Xcode on macOS, gcc on Linux).",
                fix: r#"1. Windows: Install Visual Studio Build Tools and select the "Desktop development with C++" workload: https://visualstudio.microsoft.com/downloads/ (the old `windows-build-tools` npm package is deprecated and no longer maintained).
2. macOS: `xcode-select --install`
3. Linux: `sudo apt install build-essential python3`
4. Then rebuild: `npx @electron/rebuild`"#,
            });
        }

        if js::test(
            r"version.*mismatch|NODE_MODULE_VERSION|was compiled against a different Node\.js version",
            "i",
            output,
        ) {
            diagnoses.push(Diagnosis {
                problem: "Native module version mismatch",
                cause: "The native module was compiled for a different Node.js version than Electron's internal Node.js. This happens when you `npm install` with system Node.js but run in Electron.",
                fix: r#"Rebuild native modules against Electron's Node.js:
```bash
npx @electron/rebuild
```

Or in package.json:
```json
{
  "scripts": {
    "postinstall": "electron-rebuild"
  }
}
```

If using electron-builder, add:
```json
"build": {
  "npmRebuild": true
}
```"#,
            });
        }
    }

    // ASAR issues
    if js::test(r"asar|ENOENT.*app\.asar|cannot\s*find.*asar", "i", output) {
        diagnoses.push(Diagnosis {
            problem: "ASAR packaging issue",
            cause: "Common ASAR issues: (1) Code uses __dirname which resolves to inside the ASAR archive, (2) native .node files can't be loaded from inside ASAR, (3) fs operations fail on paths inside ASAR.",
            fix: r#"1. For __dirname issues, use app.getAppPath() or app.isPackaged:
```typescript
const basePath = app.isPackaged
  ? path.join(process.resourcesPath, "app.asar.unpacked")
  : __dirname;
```

2. For native modules, unpack them from ASAR:
```json
// electron-builder
"build": {
  "asarUnpack": ["**/*.node", "**/native-module/**"]
}

// electron-forge
"packagerConfig": {
  "asar": {
    "unpack": "**/*.node"
  }
}
```

3. For file operations, use app.getPath() for writable directories:
```typescript
const dataDir = app.getPath("userData"); // Writable
```"#,
        });
    }

    // Missing resources: needs a packaging-specific path signal so a generic
    // MODULE_NOT_FOUND from a missed devDependency is not blamed on packaging.
    // Squirrel matches only after a path separator or as a log prefix.
    let looks_like_packaging = js::test(
        r"app\.asar|resourcesPath|extraResources|extraFiles|app\.asar\.unpacked|\.app\/Contents|\\AppData\\Local\\|[\\/]Program Files[\\/]|[\\/]app-\d+\.\d+\.\d+[\\/]|[\\/]Squirrel[.:\\/-]|^Squirrel:|[\\/]opt[\\/][^\\/]+[\\/]|[\\/]usr[\\/]lib[\\/][^\\/]+[\\/]|[\\/]snap[\\/]|[\\/]\.mount_[^\\/]+[\\/]|AppImage",
        "im",
        output,
    );
    if looks_like_packaging
        && js::test(
            r"ENOENT|file\s*not\s*found|cannot\s*find\s*module|MODULE_NOT_FOUND",
            "i",
            output,
        )
    {
        diagnoses.push(Diagnosis {
            problem: "Missing file or module in packaged app",
            cause: "Files present during development but missing after packaging. Common causes: (1) files not included in the ASAR, (2) dynamic require() with variable paths, (3) assets referenced by __dirname that need extraResources.",
            fix: r#"1. Add files to extraResources (outside ASAR, copied as-is):
```json
// electron-builder
"build": {
  "extraResources": [
    { "from": "assets/", "to": "assets/" }
  ]
}
```

2. Add files to extraFiles (at the app root):
```json
"build": {
  "extraFiles": [
    { "from": "config/", "to": "config/" }
  ]
}
```

3. Access with process.resourcesPath:
```typescript
const assetPath = path.join(process.resourcesPath, "assets", "file.txt");
```"#,
        });
    }

    // Permission errors
    if js::test(r"EPERM|EACCES|permission\s*denied", "i", output) {
        diagnoses.push(Diagnosis {
            problem: "Permission denied during build",
            cause: "The build process can't write to the output directory, or a file is locked by another process (common on Windows when the app is still running).",
            fix: r"1. Close any running instances of your Electron app
2. On Windows, check if the dist/ folder is open in Explorer
3. Try running the build with elevated permissions
4. Delete the dist/ and out/ folders manually, then rebuild",
        });
    }

    // Icon errors
    if js::test(
        r"icon.*not\s*found|icon.*invalid|\.ico|\.icns|\.png.*icon",
        "i",
        output,
    ) {
        diagnoses.push(Diagnosis {
            problem: "App icon error",
            cause: "Missing or invalid app icon. Each platform requires a specific format: .ico (Windows, 256x256), .icns (macOS), .png (Linux, 512x512).",
            fix: r#"Provide icons for each platform:
```json
// electron-builder
"build": {
  "win": { "icon": "assets/icon.ico" },
  "mac": { "icon": "assets/icon.icns" },
  "linux": { "icon": "assets/icon.png" }
}
```

electron-builder can auto-convert from a 512x512+ PNG if you only provide one format."#,
        });
    }

    if diagnoses.is_empty() {
        diagnoses.push(Diagnosis {
            problem: "Unrecognized build error",
            cause: "The error pattern doesn't match common Electron build failures.",
            fix: r"General troubleshooting steps:
1. Delete node_modules, package-lock.json, dist/, out/ and reinstall: `rm -rf node_modules dist out && npm install`
2. Ensure your Electron version matches your build tool's supported range
3. Check the build tool's GitHub issues for your specific error message
4. Try building with verbose logging:
   - electron-builder: `DEBUG=electron-builder npm run build`
   - electron-forge: `DEBUG=* npx electron-forge make`",
        });
    }

    let mut report = "# Build Error Diagnosis\n\n".to_string();
    if platform != "unknown" || build_tool != "unknown" {
        let mut scope: Vec<String> = Vec::new();
        if platform != "unknown" {
            scope.push(format!("platform: **{platform}**"));
        }
        if build_tool != "unknown" {
            scope.push(format!("build tool: **{build_tool}**"));
        }
        report += &format!(
            "_Scoped to {}. Platform-specific diagnoses from other platforms are suppressed._\n\n",
            scope.join(", ")
        );
    }
    for (i, d) in diagnoses.iter().enumerate() {
        report += &format!(
            "## {}. {}\n\n**Cause:** {}\n\n**Fix:**\n\n{}\n\n",
            i + 1,
            d.problem,
            d.cause,
            d.fix
        );
    }
    report
}

pub fn configure_auto_update(input: Args) -> String {
    let provider = input.str("provider").unwrap_or("undefined");
    let publish_config = match provider {
        "github" => [
            "  \"publish\": {\n    \"provider\": \"github\",\n    \"owner\": ",
            &js::json_str(input.str_or("githubOwner", "your-github-username")),
            ",\n    \"repo\": ",
            &js::json_str(input.str_or("githubRepo", "your-repo-name")),
            "\n  }",
        ]
        .concat(),
        "s3" => [
            "  \"publish\": {\n    \"provider\": \"s3\",\n    \"bucket\": ",
            &js::json_str(input.str_or("s3Bucket", "your-bucket-name")),
            "\n  }",
        ]
        .concat(),
        _ => [
            "  \"publish\": {\n    \"provider\": \"generic\",\n    \"url\": ",
            &js::json_str(input.str_or("genericUrl", "https://updates.example.com")),
            "\n  }",
        ]
        .concat(),
    };

    let auto_download = input.bool("autoDownload") != Some(false);
    let auto_install = input.bool("autoInstallOnQuit") != Some(false);

    let main_code = [
        r#"// src/main/updater.ts
import { autoUpdater } from "electron-updater";
import { BrowserWindow, ipcMain } from "electron";
import log from "electron-log";

// Route autoUpdater logs through electron-log
autoUpdater.logger = log;

export function initAutoUpdater(mainWindow: BrowserWindow): void {
  autoUpdater.autoDownload = "#,
        if auto_download { "true" } else { "false" },
        ";\n  autoUpdater.autoInstallOnAppQuit = ",
        if auto_install { "true" } else { "false" },
        r#";

  // ── Update events ──

  autoUpdater.on("checking-for-update", () => {
    log.info("Checking for updates...");
    mainWindow.webContents.send("update-status", { status: "checking" });
  });

  autoUpdater.on("update-available", (info) => {
    log.info("Update available:", info.version);
    mainWindow.webContents.send("update-status", {
      status: "available",
      version: info.version,
      releaseNotes: info.releaseNotes,
    });
  });

  autoUpdater.on("update-not-available", () => {
    log.info("App is up to date");
    mainWindow.webContents.send("update-status", { status: "up-to-date" });
  });

  autoUpdater.on("download-progress", (progress) => {
    mainWindow.webContents.send("update-status", {
      status: "downloading",
      percent: Math.round(progress.percent),
      bytesPerSecond: progress.bytesPerSecond,
      transferred: progress.transferred,
      total: progress.total,
    });
  });

  autoUpdater.on("update-downloaded", (info) => {
    log.info("Update downloaded:", info.version);
    mainWindow.webContents.send("update-status", {
      status: "downloaded",
      version: info.version,
    });
  });

  autoUpdater.on("error", (error) => {
    log.error("Update error:", error);
    mainWindow.webContents.send("update-status", {
      status: "error",
      message: error.message,
    });
  });

  // ── IPC handlers ──
"#,
        if auto_download {
            ""
        } else {
            r#"
  ipcMain.handle("update-download", () => {
    return autoUpdater.downloadUpdate();
  });
"#
        },
        r#"
  ipcMain.handle("update-install", () => {
    autoUpdater.quitAndInstall(false, true);
  });

  ipcMain.handle("update-check", () => {
    return autoUpdater.checkForUpdates();
  });

  // Check for updates on startup (after a short delay)
  setTimeout(() => {
    autoUpdater.checkForUpdates().catch((err) => {
      log.error("Update check failed:", err);
    });
  }, 3000);
}"#,
    ]
    .concat();

    let preload_code = [
        r#"// Add to your preload.ts contextBridge
{
  // Auto-update
  onUpdateStatus: (callback: (status: UpdateStatus) => void) => {
    const handler = (_event: Electron.IpcRendererEvent, status: UpdateStatus) => callback(status);
    ipcRenderer.on("update-status", handler);
    return () => ipcRenderer.removeListener("update-status", handler);
  },
  checkForUpdates: () => ipcRenderer.invoke("update-check"),"#,
        if auto_download {
            ""
        } else {
            "\n  downloadUpdate: () => ipcRenderer.invoke(\"update-download\"),"
        },
        r#"
  installUpdate: () => ipcRenderer.invoke("update-install"),
}

// Type for update status
interface UpdateStatus {
  status: "checking" | "available" | "up-to-date" | "downloading" | "downloaded" | "error";
  version?: string;
  releaseNotes?: string;
  percent?: number;
  bytesPerSecond?: number;
  transferred?: number;
  total?: number;
  message?: string;
}"#,
    ]
    .concat();

    let builder_config = [
        "// In your electron-builder config (electron-builder.yml or package.json \"build\" section)\n{\n",
        &publish_config,
        r#",
  "win": {
    "target": ["nsis"],
    "publisherName": ["Your Company Name"]
  },
  "mac": {
    "target": ["dmg", "zip"],
    "hardenedRuntime": true,
    "notarize": true
  },
  "linux": {
    "target": ["AppImage", "deb"]
  }
}"#,
    ]
    .concat();

    [
        format!("# Auto-Update Configuration ({provider})\n"),
        "## 1. Install dependencies\n\n```bash\nnpm install electron-updater electron-log\n```".into(),
        format!("## 2. Main process updater\n\n```typescript\n{main_code}\n```"),
        format!("## 3. Preload bridge additions\n\n```typescript\n{preload_code}\n```"),
        format!("## 4. Build configuration\n\n```json\n{builder_config}\n```"),
        "## 5. Usage in main entry point\n\n```typescript\nimport { initAutoUpdater } from \"./updater.js\";\n\napp.whenReady().then(() => {\n  const mainWindow = createMainWindow();\n  initAutoUpdater(mainWindow);\n});\n```".into(),
        r"## Platform-specific requirements

### Windows
- Code signing is **required** for auto-update (unsigned apps will show SmartScreen warnings)
- NSIS target is recommended (squirrel is deprecated)
- Set `publisherName` to match your code signing certificate

### macOS
- Code signing + notarization are **required**
- Must include a ZIP target (DMG alone won't work for auto-update)
- Hardened runtime must be enabled

### Linux
- AppImage format supports auto-update
- Snap and Flatpak have their own update mechanisms
- No code signing required"
            .into(),
    ]
    .join("\n\n")
}

pub fn configure_deep_linking(input: Args) -> String {
    let protocol = input.str("protocol").unwrap_or("");
    let proto = js::re(r":\/\/.*$", "").replace(protocol, "").to_lowercase();
    let proto = proto.as_str();
    let single_instance = input.bool("singleInstance") != Some(false);

    let single_instance_block = if single_instance {
        r#"// Enforce single instance
const gotTheLock = app.requestSingleInstanceLock();

if (!gotTheLock) {
  app.quit();
} else {
  app.on("second-instance", (_event, commandLine) => {
    // Windows/Linux: the URL is in the command line arguments
    const url = commandLine.find((arg) => arg.startsWith(`${PROTOCOL}://`));
    if (url) {
      handleDeepLink(url);
    }

    // Focus the main window
    const mainWindow = BrowserWindow.getAllWindows()[0];
    if (mainWindow) {
      if (mainWindow.isMinimized()) mainWindow.restore();
      mainWindow.focus();
    }
  });
}"#
    } else {
        ""
    };

    let routes_block = match input.arr("routes") {
        Some(routes) => {
            let cases: Vec<String> = routes
                .iter()
                .map(|r| {
                    let path = r["path"].as_str().unwrap_or("");
                    let desc = r["description"].as_str().unwrap_or("");
                    format!(
                        "      case linkPath.startsWith({}): // {}\n        break;",
                        js::json_str(&path.replacen("/*", "", 1)),
                        js::one_line(desc)
                    )
                })
                .collect();
            [
                "\n\n    // Handle specific routes\n    switch (true) {\n",
                &cases.join("\n"),
                "\n      default:\n        console.warn(`Unknown deep link path: ${linkPath}`);\n    }",
            ]
            .concat()
        }
        None => String::new(),
    };

    let main_code = [
        r#"// src/main/deep-link.ts
import { app, BrowserWindow } from "electron";
import * as path from "node:path";

const PROTOCOL = ""#,
        proto,
        r#"";

// Register as default handler for the protocol
if (process.defaultApp) {
  // During development, register with the full path to the script
  if (process.argv.length >= 2) {
    app.setAsDefaultProtocolClient(PROTOCOL, process.execPath, [
      path.resolve(process.argv[1]),
    ]);
  }
} else {
  app.setAsDefaultProtocolClient(PROTOCOL);
}

"#,
        single_instance_block,
        r#"

// macOS: handle open-url event
app.on("open-url", (event, url) => {
  event.preventDefault();
  handleDeepLink(url);
});

export function handleDeepLink(url: string): void {
  try {
    const parsed = new URL(url);
    if (parsed.protocol !== `${PROTOCOL}:`) return;

    // myapp://settings           -> host="settings", pathname=""
    // myapp://settings/sub       -> host="settings", pathname="/sub"
    // myapp:settings             -> host="",         pathname="settings"
    // myapp:/settings            -> host="",         pathname="/settings"
    //
    // Normalize all four into a single leading-slash path so route matching
    // is consistent regardless of how the OS handed the URL to us.
    const rawPath = parsed.pathname || "";
    const host = parsed.host || "";
    const linkPath = host
      ? `/${host}${rawPath}`
      : rawPath.startsWith("/")
        ? rawPath
        : `/${rawPath}`;
    const params = Object.fromEntries(parsed.searchParams);

    console.log(`Deep link: path=${linkPath}, params=${JSON.stringify(params)}`);

    // Route the deep link
    const mainWindow = BrowserWindow.getAllWindows()[0];
    if (mainWindow) {
      mainWindow.webContents.send("deep-link", { path: linkPath, params, raw: url });
    }"#,
        &routes_block,
        r#"
  } catch (err) {
    console.error("Invalid deep link URL:", url, err);
  }
}

// Handle deep link from app launch (cold start)
export function handleDeepLinkOnLaunch(): void {
  // Windows/Linux: URL is in process.argv
  const url = process.argv.find((arg) => arg.startsWith(`${PROTOCOL}://`));
  if (url) {
    // Delay to ensure the window is ready
    setTimeout(() => handleDeepLink(url), 500);
  }
}"#,
    ]
    .concat();

    let preload_addition = r#"// Add to preload.ts
{
  onDeepLink: (callback: (data: { path: string; params: Record<string, string>; raw: string }) => void) => {
    const handler = (_e: Electron.IpcRendererEvent, data: { path: string; params: Record<string, string>; raw: string }) => callback(data);
    ipcRenderer.on("deep-link", handler);
    return () => ipcRenderer.removeListener("deep-link", handler);
  },
}"#;

    let builder_config = format!(
        r#"// electron-builder configuration
{{
  "protocols": [
    {{
      "name": "{proto} Protocol",
      "schemes": ["{proto}"]
    }}
  ],
  "mac": {{
    "extendInfo": {{
      "CFBundleURLTypes": [
        {{
          "CFBundleURLSchemes": ["{proto}"],
          "CFBundleURLName": "{proto} Protocol"
        }}
      ]
    }}
  }},
  "linux": {{
    "mimeTypes": ["x-scheme-handler/{proto}"]
  }}
}}"#
    );

    let forge_config = format!(
        r#"// Electron Forge configuration
{{
  "packagerConfig": {{
    "protocols": [
      {{
        "name": "{proto} Protocol",
        "schemes": ["{proto}"]
      }}
    ]
  }}
}}"#
    );

    let entry_usage = r#"// src/main/index.ts
import { app } from "electron";
import { handleDeepLinkOnLaunch } from "./deep-link.js";

app.whenReady().then(() => {
  createMainWindow();
  // Cold-start deep link: on Windows/Linux the URL is in process.argv at launch.
  // Call AFTER the main window exists so handleDeepLink can forward to it.
  handleDeepLinkOnLaunch();
});"#;

    [
        format!("# Deep Linking: {proto}://\n"),
        format!("## Main Process\n\n```typescript\n{main_code}\n```"),
        format!("## Wire into the Main Entry Point\n\n```typescript\n{entry_usage}\n```\n\nCalling `handleDeepLinkOnLaunch` is what makes cold-start deep links work on Windows and Linux; the `open-url` listener already covers macOS and the `second-instance` listener covers subsequent launches."),
        format!("## Preload Addition\n\n```typescript\n{preload_addition}\n```"),
        format!("## electron-builder Config\n\n```json\n{builder_config}\n```"),
        format!("## Electron Forge Config\n\n```json\n{forge_config}\n```"),
        format!(
            r#"## Testing Deep Links

```bash
# macOS
open "{proto}://some/path?key=value"

# Windows (PowerShell)
Start-Process "{proto}://some/path?key=value"

# Linux
xdg-open "{proto}://some/path?key=value"
```"#
        ),
        r"## Platform Notes

### macOS
- Protocol registration is via Info.plist (handled by the build config above)
- The `open-url` event fires when the app is already running
- On cold start, macOS passes the URL via the `open-url` event after `ready`

### Windows
- Protocol is registered in the Windows Registry (handled by the installer)
- On cold start, the URL is in `process.argv`
- On second instance, the URL is in the `second-instance` event's `commandLine`
- During development, `process.defaultApp` is true so the script path is added to the registry

### Linux
- Protocol is registered via .desktop file's MimeType field
- Behavior similar to Windows (URL in argv or second-instance)"
            .into(),
    ]
    .join("\n\n")
}

pub fn scaffold_project(input: Args) -> String {
    let name = input.str("name").unwrap_or("undefined");
    let framework = input.str_or("framework", "react");
    let build_tool = input.str_or("buildTool", "electron-vite");
    let features: Vec<&str> = input
        .arr("features")
        .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    let has = |f: &str| features.contains(&f);

    let mut sections: Vec<String> = vec![format!("# Scaffold: {name}\n")];

    if build_tool == "electron-vite" {
        sections.push(format!("## Quick Start (recommended)\n\n```bash\nnpm create @quick-start/electron@latest {name} -- --template {framework}-ts\ncd {name}\nnpm install\nnpm run dev\n```\n\nThis uses electron-vite's official scaffolding. Below are the key files you'll want to customize.\n"));
    } else if build_tool == "electron-forge" {
        let template = if framework == "react" {
            "webpack-typescript"
        } else {
            "vite-typescript"
        };
        sections.push(format!("## Quick Start (recommended)\n\n```bash\nnpm init electron-app@latest {name} -- --template={template}\ncd {name}\nnpm install\nnpm start\n```\n\nThis uses Electron Forge's official scaffolding. Below are the key files you'll want to customize.\n"));
    }

    let app_ext = match framework {
        "vue" => "vue",
        "svelte" => "svelte",
        _ => "tsx",
    };
    let main_ext = match framework {
        "vue" | "svelte" => "ts",
        _ => "tsx",
    };
    let config_note = if build_tool == "electron-vite" {
        "Build config"
    } else {
        "or equivalent"
    };
    sections.push(format!(
        r"## Project Structure

```
{name}/
├── src/
│   ├── main/
│   │   ├── index.ts          # Main process entry
│   │   └── ipc.ts            # IPC handlers
│   ├── preload/
│   │   └── index.ts          # Preload bridge
│   └── renderer/
│       ├── src/
│       │   ├── App.{app_ext}
│       │   └── main.{main_ext}
│       └── index.html
├── electron.vite.config.ts   # {config_note}
├── package.json
└── tsconfig.json
```"
    ));

    let tray = has("tray");
    let auto_update = has("auto-update");
    let main_code = [
        "// src/main/index.ts\nimport { app, BrowserWindow",
        if tray { ", Tray, Menu, nativeImage" } else { "" },
        " } from \"electron\";\nimport * as path from \"node:path\";\nimport { registerIpcHandlers } from \"./ipc.js\";\n",
        if auto_update {
            "import { autoUpdater } from \"electron-updater\";\n"
        } else {
            ""
        },
        r#"
function createMainWindow(): BrowserWindow {
  const win = new BrowserWindow({
    width: 1200,
    height: 800,
    webPreferences: {
      preload: path.join(__dirname, "../preload/index.js"),
      contextIsolation: true,
      sandbox: true,
    },
  });

  // Load the app
  if (process.env.ELECTRON_RENDERER_URL) {
    win.loadURL(process.env.ELECTRON_RENDERER_URL);
  } else {
    win.loadFile(path.join(__dirname, "../renderer/index.html"));
  }
"#,
        if tray {
            "\n  // Don't quit on window close -- hide to tray\n  win.on(\"close\", (event) => {\n    event.preventDefault();\n    win.hide();\n  });\n"
        } else {
            ""
        },
        "\n  return win;\n}\n",
        if tray {
            "\nfunction createTray(win: BrowserWindow): Tray {\n  const icon = nativeImage.createFromPath(path.join(__dirname, \"../../resources/icon.png\"));\n  const tray = new Tray(icon.resize({ width: 16, height: 16 }));\n  tray.setContextMenu(Menu.buildFromTemplate([\n    { label: \"Show\", click: () => win.show() },\n    { type: \"separator\" },\n    { label: \"Quit\", click: () => { win.destroy(); app.quit(); } },\n  ]));\n  tray.on(\"click\", () => win.show());\n  return tray;\n}\n"
        } else {
            ""
        },
        "\napp.whenReady().then(() => {\n  const mainWindow = createMainWindow();\n  registerIpcHandlers();\n",
        if tray { "  createTray(mainWindow);\n" } else { "" },
        if auto_update {
            "  autoUpdater.checkForUpdatesAndNotify();\n"
        } else {
            ""
        },
        r#"
  app.on("activate", () => {
    if (BrowserWindow.getAllWindows().length === 0) {
      createMainWindow();
    }
  });
});

app.on("window-all-closed", () => {
  if (process.platform !== "darwin") app.quit();
});"#,
    ]
    .concat();
    sections.push(format!(
        "## Main Process\n\n```typescript\n{main_code}\n```"
    ));

    let ipc_code = r#"// src/main/ipc.ts
import { ipcMain, dialog, app } from "electron";

export function registerIpcHandlers(): void {
  // Example: get app version
  ipcMain.handle("get-app-version", () => {
    return app.getVersion();
  });

  // Example: show open dialog
  ipcMain.handle("show-open-dialog", async (_event, options: Electron.OpenDialogOptions) => {
    return dialog.showOpenDialog(options);
  });

  // Example: get platform info
  ipcMain.handle("get-platform", () => {
    return { platform: process.platform, arch: process.arch };
  });
}"#;
    sections.push(format!("## IPC Handlers\n\n```typescript\n{ipc_code}\n```"));

    let preload_code = r#"// src/preload/index.ts
import { contextBridge, ipcRenderer } from "electron";

contextBridge.exposeInMainWorld("electronAPI", {
  getAppVersion: (): Promise<string> => ipcRenderer.invoke("get-app-version"),
  showOpenDialog: (options: Electron.OpenDialogOptions) => ipcRenderer.invoke("show-open-dialog", options),
  getPlatform: (): Promise<{ platform: string; arch: string }> => ipcRenderer.invoke("get-platform"),
});"#;
    sections.push(format!(
        "## Preload Bridge\n\n```typescript\n{preload_code}\n```"
    ));

    let types_code = r"// src/types/electron.d.ts
export interface ElectronAPI {
  getAppVersion(): Promise<string>;
  showOpenDialog(options: Electron.OpenDialogOptions): Promise<Electron.OpenDialogReturnValue>;
  getPlatform(): Promise<{ platform: string; arch: string }>;
}

declare global {
  interface Window {
    electronAPI: ElectronAPI;
  }
}";
    sections.push(format!(
        "## Type Declarations\n\n```typescript\n{types_code}\n```"
    ));

    sections.push(
        r"## Security Checklist

After scaffolding, verify these settings:

- [x] contextIsolation: true (default since Electron 12)
- [x] sandbox: true (default since Electron 20)
- [x] nodeIntegration: false (default since Electron 5)
- [ ] Add Content Security Policy (use `electron_configure_csp`)
- [ ] Configure fuses for production (use `electron_configure_fuses`)
- [ ] Add will-navigate handler to restrict navigation
- [ ] Add setWindowOpenHandler to control popups
- [ ] Validate IPC sender in security-sensitive handlers"
            .into(),
    );

    // The generated main process uses `__dirname`, which every common Electron
    // bundler injects into ESM output; raw ESM Node does not define it.
    sections.push(
        r#"## Note on `__dirname`

The generated main process uses `__dirname` to resolve the preload path.
Every common Electron bundler (electron-vite, Electron Forge with the Vite or
webpack template, electron-builder + tsc) injects `__dirname` into ESM output,
so this works as-is. If you run raw ESM Node without a bundler, replace it
with:

```typescript
import { fileURLToPath } from "node:url";
const __dirname = path.dirname(fileURLToPath(import.meta.url));
```

Or, on Node 20.11+, use `import.meta.dirname` directly."#
            .into(),
    );

    sections.join("\n\n")
}

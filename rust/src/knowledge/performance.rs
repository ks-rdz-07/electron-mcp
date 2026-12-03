//! `electron_audit_performance`: the 7 official performance anti-patterns.

use super::js::{self, Args};
use super::static_analysis::strip_comments;
use serde_json::Value;

struct Finding {
    pattern: String,
    severity: &'static str,
    detail: String,
    fix: String,
}

const HEAVY_MODULES: &[&str] = &[
    "sharp",
    "sqlite3",
    "better-sqlite3",
    "canvas",
    "@napi-rs/canvas",
    "node-canvas-prebuilt",
    "puppeteer",
    "playwright",
    "ffmpeg",
    "jimp",
    "onnxruntime-node",
    "@tensorflow/tfjs-node",
];

const POLYFILLS: &[&str] = &[
    "core-js",
    "@babel/polyfill",
    "regenerator-runtime",
    "whatwg-fetch",
    "promise-polyfill",
    "unfetch",
];

const BUNDLERS: &[&str] = &[
    "electron-vite",
    "esbuild",
    "webpack",
    "vite",
    "@electron-forge/plugin-vite",
    "@electron-forge/plugin-webpack",
    "rollup",
    "parcel",
];

/// Escape for embedding in a regex source, like the TS `escapeRegex`.
fn escape_regex(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if ".*+?^${}()|[]\\".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// `Object.keys(x || {}).length` for a parsed JSON value.
fn key_count(v: Option<&Value>) -> usize {
    if !js::truthy(v) {
        return 0;
    }
    match v {
        Some(Value::Object(m)) => m.len(),
        Some(Value::Array(a)) => a.len(),
        Some(Value::String(s)) => s.encode_utf16().count(),
        _ => 0,
    }
}

pub fn audit_performance(input: Args) -> String {
    let main_code = input.str_or("mainCode", "");
    let renderer_code = input.str_or("rendererCode", "");
    let preload_code = input.str_or("preloadCode", "");
    let package_json = input.str_or("packageJson", "");
    let mut findings: Vec<Finding> = Vec::new();

    if !main_code.is_empty() {
        // Comments stripped; strings kept because the module check needs them.
        let code = strip_comments(main_code);

        // 1. Eager loading: only column-0 (module-scope) imports/requires.
        for module in HEAVY_MODULES {
            let m = escape_regex(module);
            let eager = js::compile(
                &format!(
                    r#"(?:^|\n)import\s[^;\n]*from\s+['"]{m}['"]|(?:^|\n)(?:export\s+)?(?:const|let|var)\s+[^=\n]*=\s*require\s*\(\s*['"]{m}['"]"#
                ),
                "m",
            );
            if eager.is_match(&code) {
                findings.push(Finding {
                    pattern: format!("Eager loading of heavy module: {module}"),
                    severity: "MEDIUM",
                    detail: format!("'{module}' is imported at the top level. Heavy modules delay app startup because they're loaded before the window is created. Each require() on Windows is especially slow due to NTFS."),
                    fix: "Lazy-load the module inside the function that needs it:\n```typescript\n// Before (slow startup)\nimport sharp from \"sharp\";\n\n// After (fast startup)\nasync function processImage() {\n  const sharp = await import(\"sharp\");\n  // use sharp...\n}\n```".into(),
                });
            }
        }

        // 2. Synchronous main-process operations, all listed in one finding.
        let mut matched: Vec<&str> = Vec::new();
        if js::test(
            r"fs\.readFileSync|fs\.writeFileSync|fs\.mkdirSync|fs\.readdirSync",
            "",
            &code,
        ) {
            matched.push("fs *Sync calls");
        }
        if js::test(r"\bexecSync\b|\bspawnSync\b", "", &code) {
            matched.push("child_process *Sync");
        }
        if !matched.is_empty() {
            findings.push(Finding {
                pattern: format!("Synchronous main-process operations: {}", matched.join(", ")),
                severity: "MEDIUM",
                detail: "Synchronous operations on the main thread block ALL windows and IPC communication. The entire app freezes until the operation completes.".into(),
                fix: "Replace with async equivalents:\n```typescript\n// Before\nconst data = fs.readFileSync(\"file.txt\", \"utf-8\");\n\n// After\nconst data = await fs.promises.readFile(\"file.txt\", \"utf-8\");\n```\n\nFor CPU-intensive work, use a utility process:\n```typescript\nconst worker = utilityProcess.fork(\"heavy-work.js\");\n```".into(),
            });
        }

        // 3. Multiple BrowserWindows at startup
        let bw_count = js::re(r"new\s+BrowserWindow\s*\(", "")
            .find_iter(&code)
            .count();
        if bw_count > 2 {
            findings.push(Finding {
                pattern: format!("{bw_count} BrowserWindow instances created"),
                severity: "MEDIUM",
                detail: format!(
                    "Each BrowserWindow adds 150-250MB of memory. {bw_count} windows at startup means {}MB+ just for empty windows.",
                    bw_count * 200
                ),
                fix: "Create windows lazily -- only when the user requests them. Consider using tabs or views instead of separate windows.".into(),
            });
        }
    }

    if !renderer_code.is_empty() {
        let code = strip_comments(renderer_code);

        // 4. Unnecessary polyfills: an actual import or require of the package.
        for poly in POLYFILLS {
            let p = escape_regex(poly);
            let import_re = js::compile(
                &format!(r#"(?:require\s*\(\s*|from\s+|import\s+)['"]{p}(?:['"]|\/)"#),
                "",
            );
            if import_re.is_match(&code) {
                findings.push(Finding {
                    pattern: format!("Unnecessary polyfill: {poly}"),
                    severity: "LOW",
                    detail: format!("'{poly}' polyfills web APIs that Electron's Chromium already supports natively. Polyfills add bundle size and startup time for no benefit in Electron."),
                    fix: format!("Remove the polyfill. Electron's Chromium supports: Promise, async/await, fetch, Array.from, Object.assign, Map, Set, Symbol, WeakMap, and all modern JS features. Remove '{poly}' from your dependencies."),
                });
            }
        }

        // 5. CDN-loaded resources
        if js::test(r"https?:\/\/(?:cdn|unpkg|jsdelivr|cdnjs)\b", "", &code) {
            findings.push(Finding {
                pattern: "CDN-loaded resources".into(),
                severity: "MEDIUM",
                detail: "Loading resources from CDNs adds network latency to an app that has all resources available locally. It also fails when offline.".into(),
                fix: "Bundle all assets locally. Install libraries via npm and import them in your bundler. For fonts, download and include them in your assets directory.".into(),
            });
        }
    }

    if !preload_code.is_empty() {
        let code = strip_comments(preload_code);

        // 6. Heavy preload
        let import_count = js::re(r"import\s+|require\s*\(", "")
            .find_iter(&code)
            .count();
        if import_count > 10 {
            findings.push(Finding {
                pattern: format!("Heavy preload script ({import_count} imports)"),
                severity: "MEDIUM",
                detail: "The preload script loads before the page content is visible. Too many imports in preload delay the first paint.".into(),
                fix: "Keep the preload minimal -- only contextBridge setup and IPC wrappers. Move logic to the main process or renderer.".into(),
            });
        }
    }

    // 7. Unbundled code check. Invalid JSON (or `null`, which throws on
    // property access in JS) is skipped.
    if !package_json.is_empty()
        && let Ok(pkg) = serde_json::from_str::<Value>(package_json)
        && !pkg.is_null()
    {
        let dep_count = key_count(pkg.get("dependencies"));
        let dev = pkg.get("devDependencies");
        let has_bundler = BUNDLERS
            .iter()
            .any(|b| js::truthy(dev.and_then(|d| d.as_object()).and_then(|d| d.get(*b))));
        if dep_count > 20 && !has_bundler {
            findings.push(Finding {
                pattern: format!("{dep_count} runtime dependencies without apparent bundler"),
                severity: "MEDIUM",
                detail: "Many runtime dependencies without a bundler means Node.js resolves and loads each module individually at startup. On Windows with NTFS, each require() can take 5-20ms.".into(),
                fix: "Use a bundler (electron-vite, esbuild, webpack) to bundle your main and preload code into single files. This dramatically improves startup time.".into(),
            });
        }
    }

    if main_code.is_empty()
        && renderer_code.is_empty()
        && preload_code.is_empty()
        && package_json.is_empty()
    {
        return "Please provide at least one of: mainCode, rendererCode, preloadCode, or packageJson to analyze.".into();
    }

    if findings.is_empty() {
        return "# Performance Audit: CLEAN\n\nNo performance anti-patterns detected. Note: this is a static analysis -- profile your app with Chrome DevTools (View > Toggle Developer Tools) for runtime performance data.".into();
    }

    let mut report = format!("# Performance Audit: {} FINDING(S)\n\n", findings.len());
    for (i, f) in findings.iter().enumerate() {
        report += &format!(
            "## {}. [{}] {}\n\n{}\n\n### Fix\n\n{}\n\n---\n\n",
            i + 1,
            f.severity,
            f.pattern,
            f.detail,
            f.fix
        );
    }
    report += r"## General Performance Tips

1. **Measure first**: Use `process.getCreationTime()` and `performance.now()` to find actual bottlenecks
2. **Lazy-load everything**: Don't import modules until they're needed
3. **Use utility processes**: For CPU-intensive work, spawn a utility process
4. **Profile with DevTools**: Chrome DevTools Performance tab works in Electron
5. **Monitor memory**: `process.memoryUsage()` and DevTools Memory tab";
    report
}

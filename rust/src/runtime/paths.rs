//! Path guards: where start_app may launch from and where tools may write.
//! Same rules and error text as the Node server's process-manager.ts.

use crate::bail;
use crate::runtime::util::Result;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

/// On Windows, turns Git Bash / MSYS style paths (/c/Users/x) into drive paths (C:/Users/x).
pub fn from_msys_path(p: &str) -> String {
    if cfg!(windows) {
        let b = p.as_bytes();
        if b.len() >= 2
            && b[0] == b'/'
            && b[1].is_ascii_alphabetic()
            && (b.len() == 2 || b[2] == b'/')
        {
            let rest = if b.len() == 2 { "/" } else { &p[2..] };
            return format!("{}:{rest}", (b[1] as char).to_ascii_uppercase());
        }
    }
    p.to_string()
}

/// `path.resolve`: absolute, with `.` and `..` removed.
pub fn resolve(p: &str) -> PathBuf {
    let abs = std::path::absolute(p).unwrap_or_else(|_| PathBuf::from(p));
    let mut out = PathBuf::new();
    for c in abs.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

fn strip_verbatim(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    match s.strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => p,
    }
}

/// Resolve a path that may not exist yet, following symlinks on every existing
/// ancestor so a symlink escape (`outdir -> /etc`) cannot bypass the checks.
pub fn resolve_output_path(p: &str) -> PathBuf {
    let resolved = resolve(&from_msys_path(p));
    let mut missing = Vec::new();
    let mut current = resolved.clone();
    while !current.exists() {
        let Some(name) = current.file_name().map(|n| n.to_os_string()) else {
            return resolved;
        };
        missing.push(name);
        if !current.pop() {
            return resolved;
        }
    }
    match std::fs::canonicalize(&current) {
        Ok(real) => {
            let mut out = strip_verbatim(real);
            out.extend(missing.iter().rev());
            out
        }
        Err(_) => resolved,
    }
}

fn split_roots(var: &str) -> Vec<PathBuf> {
    match std::env::var(var) {
        Ok(raw) if !raw.trim().is_empty() => raw
            .trim()
            .split([';', '|'])
            .map(|p| resolve_output_path(p.trim()))
            .collect(),
        _ => Vec::new(),
    }
}

pub fn allowed_roots() -> Vec<PathBuf> {
    split_roots("ELECTRON_MCP_ALLOWED_ROOTS")
}

fn output_roots() -> Vec<PathBuf> {
    split_roots("ELECTRON_MCP_OUTPUT_ROOTS")
}

fn join_roots(roots: &[PathBuf]) -> String {
    roots
        .iter()
        .map(|r| r.display().to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

/// True when `candidate` is exactly `root` or a path under it (component-wise,
/// so `/tmp/out-evil` is not inside `/tmp/out`). Case-insensitive on Windows.
pub fn is_path_inside(root: &Path, candidate: &Path) -> bool {
    let norm = |p: &Path| {
        let s = resolve_output_path(&p.to_string_lossy())
            .to_string_lossy()
            .to_string();
        PathBuf::from(if cfg!(windows) { s.to_lowercase() } else { s })
    };
    norm(candidate).starts_with(norm(root))
}

pub fn assert_app_path_allowed(app_path: &str) -> Result<PathBuf> {
    let resolved = resolve_output_path(app_path);
    let roots = allowed_roots();
    if !roots.is_empty() && !roots.iter().any(|r| is_path_inside(r, &resolved)) {
        bail!(
            "App path {} is outside ELECTRON_MCP_ALLOWED_ROOTS ({})",
            resolved.display(),
            join_roots(&roots)
        );
    }
    Ok(resolved)
}

pub fn home_dir() -> PathBuf {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    PathBuf::from(std::env::var(var).unwrap_or_default())
}

/// System and credential locations tools never write to or read from, even
/// with no allowlist configured.
static BLOCKED_ROOTS: LazyLock<Vec<PathBuf>> = LazyLock::new(|| {
    let home = home_dir();
    let mut roots: Vec<PathBuf> = [
        ".ssh",
        ".gnupg",
        ".aws",
        ".kube",
        ".docker",
        ".config/gcloud",
        ".azure",
        ".config/gh",
        ".config/git/credentials",
        ".git-credentials",
        ".npmrc",
        ".netrc",
        "_netrc",
        ".pypirc",
    ]
    .iter()
    .map(|rel| rel.split('/').fold(home.clone(), |p, part| p.join(part)))
    .collect();
    if cfg!(windows) {
        let env_or = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.to_string());
        roots.extend([
            PathBuf::from(env_or("SystemRoot", r"C:\Windows")),
            PathBuf::from(env_or("ProgramFiles", r"C:\Program Files")),
            PathBuf::from(env_or("ProgramFiles(x86)", r"C:\Program Files (x86)")),
            PathBuf::from(env_or("ProgramData", r"C:\ProgramData")),
            home.join("AppData").join("Roaming").join("gnupg"),
            home.join("AppData").join("Roaming").join("gcloud"),
        ]);
    } else {
        roots.extend(
            [
                "/etc", "/proc", "/sys", "/usr", "/bin", "/sbin", "/boot", "/dev", "/root",
                "/var/run", "/var/lib",
            ]
            .map(PathBuf::from),
        );
    }
    roots
});

/// Validate a path a tool will write to. Returns the resolved path.
pub fn validate_output_path(file_path: &str) -> Result<PathBuf> {
    if file_path.trim().is_empty() {
        bail!("Output path must be a non-empty string");
    }
    let resolved = resolve_output_path(file_path);
    if let Some(blocked) = BLOCKED_ROOTS.iter().find(|r| is_path_inside(r, &resolved)) {
        bail!(
            "Refusing to write to sensitive location: {} (matches blocked root {})",
            resolved.display(),
            blocked.display()
        );
    }
    let roots = output_roots();
    if !roots.is_empty() && !roots.iter().any(|r| is_path_inside(r, &resolved)) {
        bail!(
            "Output path {} is outside ELECTRON_MCP_OUTPUT_ROOTS ({})",
            resolved.display(),
            join_roots(&roots)
        );
    }
    Ok(resolved)
}

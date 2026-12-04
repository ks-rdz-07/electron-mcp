//! Files a tool wrote (failure screenshots, storage state), named by an
//! `electron://artifact/<id>` URI as in the Node server's artifacts.ts.

use crate::runtime::util::{now_ms, random_hex};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

pub struct Artifact {
    pub id: String,
    pub process_id: String,
    pub kind: &'static str,
    pub path: PathBuf,
    pub mime_type: String,
}

static ARTIFACTS: LazyLock<Mutex<Vec<Artifact>>> = LazyLock::new(Mutex::default);

/// Register a file and return its `electron://artifact/<id>` URI.
pub fn register(process_id: &str, kind: &'static str, path: &Path, mime: Option<&str>) -> String {
    let p = path.to_string_lossy();
    let default = match kind {
        "screenshot" if p.ends_with(".jpg") || p.ends_with(".jpeg") => "image/jpeg",
        "screenshot" => "image/png",
        "trace" | "cpuprofile" | "heapsnapshot" | "har" => "application/json",
        "pdf" => "application/pdf",
        "mhtml" => "multipart/related",
        _ => "application/octet-stream",
    };
    let id = format!("art-{}-{}", now_ms(), random_hex(3));
    ARTIFACTS.lock().unwrap().push(Artifact {
        id: id.clone(),
        process_id: process_id.to_string(),
        kind,
        path: std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf()),
        mime_type: mime.unwrap_or(default).to_string(),
    });
    format!("electron://artifact/{id}")
}

//! Small helpers shared by the runtime tools: errors, timeouts, JS-style JSON
//! output, timestamps and a minimal HTTP GET for the DevTools endpoints.

use serde_json::{Map, Value};
use std::future::Future;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// A tool failure: the text the Node server would put in its error result,
/// plus the CDP error code when the failure came from a protocol response.
#[derive(Debug, Clone)]
pub struct Error {
    pub message: String,
    pub code: Option<i64>,
}

pub type Result<T> = std::result::Result<T, Error>;

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<String> for Error {
    fn from(message: String) -> Self {
        Error {
            message,
            code: None,
        }
    }
}

impl From<&str> for Error {
    fn from(message: &str) -> Self {
        message.to_string().into()
    }
}

/// `return Err(format!(...).into())`
#[macro_export]
macro_rules! bail {
    ($($arg:tt)*) => { return Err($crate::runtime::util::Error::from(format!($($arg)*))) };
}

/// Node's `withTimeout`: same error text, `<label> timed out after <ms>ms`.
pub async fn with_timeout<T>(
    fut: impl Future<Output = Result<T>>,
    ms: u64,
    label: &str,
) -> Result<T> {
    match tokio::time::timeout(Duration::from_millis(ms), fut).await {
        Ok(r) => r,
        Err(_) => Err(format!("{label} timed out after {ms}ms").into()),
    }
}

pub async fn sleep_ms(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// `new Date(ms).toISOString()`, e.g. `2026-12-03T12:04:05.006Z`.
pub fn iso(ms: u64) -> String {
    let secs = ms / 1000;
    let (h, m, s) = (secs / 3600 % 24, secs / 60 % 60, secs % 60);
    // Days to civil date (Howard Hinnant's algorithm).
    let z = (secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(mo <= 2);
    format!(
        "{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}.{:03}Z",
        ms % 1000
    )
}

pub fn iso_now() -> String {
    iso(now_ms())
}

/// A JS number as JSON: whole values print without `.0`, like JSON.stringify.
pub fn num(f: f64) -> Value {
    if f.fract() == 0.0 && f.abs() < 9_007_199_254_740_992.0 {
        Value::from(f as i64)
    } else {
        Value::from(f)
    }
}

/// Builds a JSON object in insertion order and drops `None` values, which is
/// what JSON.stringify does with `undefined` properties.
#[derive(Default)]
pub struct Obj(pub Map<String, Value>);

impl Obj {
    pub fn new() -> Self {
        Obj(Map::new())
    }
    pub fn set(mut self, k: &str, v: impl Into<Value>) -> Self {
        self.0.insert(k.to_string(), v.into());
        self
    }
    pub fn opt<V: Into<Value>>(mut self, k: &str, v: Option<V>) -> Self {
        if let Some(v) = v {
            self.0.insert(k.to_string(), v.into());
        }
        self
    }
    /// Spread another object's keys in (`{ ...a, ...b }`).
    pub fn extend(mut self, other: &Value) -> Self {
        if let Some(m) = other.as_object() {
            for (k, v) in m {
                self.0.insert(k.clone(), v.clone());
            }
        }
        self
    }
    pub fn build(self) -> Value {
        Value::Object(self.0)
    }
}

/// `JSON.stringify(value, null, 2)`.
pub fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}

/// Node's `fetch` messages, so error text matches the Node server.
pub const FETCH_FAILED: &str = "fetch failed";
pub const ABORTED: &str = "The operation was aborted due to timeout";

/// GET `http://127.0.0.1:<port><path>` and return (status, body). Chromium's
/// DevTools server only speaks HTTP/1.1 and sends a Content-Length.
pub async fn http_get(port: u16, path: &str, timeout_ms: u64) -> Result<(u16, String)> {
    let fut = async {
        let fail = |_| Error::from(FETCH_FAILED);
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .map_err(fail)?;
        let req =
            format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
        s.write_all(req.as_bytes()).await.map_err(fail)?;
        let mut raw = Vec::new();
        let mut buf = [0u8; 16 * 1024];
        loop {
            let n = s.read(&mut buf).await.map_err(fail)?;
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&buf[..n]);
            // Stop once the whole body is in, even if the server keeps the socket open.
            if let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&raw[..end]).to_ascii_lowercase();
                let len = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"))
                    .and_then(|v| v.trim().parse::<usize>().ok());
                if len.is_some_and(|len| raw.len() >= end + 4 + len) {
                    break;
                }
            }
        }
        let text = String::from_utf8_lossy(&raw);
        let (head, body) = text.split_once("\r\n\r\n").ok_or(FETCH_FAILED)?;
        let status = head
            .split_whitespace()
            .nth(1)
            .and_then(|c| c.parse().ok())
            .ok_or(FETCH_FAILED)?;
        Ok((status, body.to_string()))
    };
    match tokio::time::timeout(Duration::from_millis(timeout_ms), fut).await {
        Ok(r) => r,
        Err(_) => Err(ABORTED.into()),
    }
}

/// GET and parse JSON; a non-2xx status is `HTTP <status>`.
pub async fn http_json(port: u16, path: &str, timeout_ms: u64) -> Result<Value> {
    let (status, body) = http_get(port, path, timeout_ms).await?;
    if !(200..300).contains(&status) {
        bail!("HTTP {status}");
    }
    serde_json::from_str(&body).map_err(|e| e.to_string().into())
}

/// A short random hex string (`crypto.randomBytes(n).toString("hex")`).
pub fn random_hex(bytes: usize) -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
    );
    format!("{:016x}", h.finish())[..bytes * 2].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_matches_javascript() {
        assert_eq!(iso(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso(951_782_400_123), "2000-02-29T00:00:00.123Z");
        assert_eq!(iso(1_796_299_445_006), "2026-12-03T12:04:05.006Z");
    }

    #[test]
    fn obj_skips_none_and_keeps_order() {
        let v = Obj::new()
            .set("b", 1)
            .opt::<u8>("x", None)
            .set("a", 2)
            .build();
        assert_eq!(v.to_string(), r#"{"b":1,"a":2}"#);
    }

    #[test]
    fn num_prints_like_javascript() {
        assert_eq!(num(400.0).to_string(), "400");
        assert_eq!(num(400.5).to_string(), "400.5");
    }
}

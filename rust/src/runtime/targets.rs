//! CDP target selection. Targets are kept as the raw JSON objects
//! `/json/list` returns (plus `port`), so tools print them like Node does.

use crate::bail;
use crate::runtime::util::Result;
use regex::Regex;
use serde_json::{Map, Value};
use std::sync::LazyLock;

pub type Target = Map<String, Value>;

pub fn field<'a>(t: &'a Target, k: &str) -> &'a str {
    t.get(k).and_then(Value::as_str).unwrap_or("")
}

pub fn id(t: &Target) -> &str {
    field(t, "id")
}

pub fn ty(t: &Target) -> &str {
    field(t, "type")
}

pub fn ws_url(t: &Target) -> Option<&str> {
    t.get("webSocketDebuggerUrl")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

pub fn port(t: &Target) -> Option<u16> {
    t.get("port").and_then(Value::as_u64).map(|p| p as u16)
}

/// The DevTools front-end rather than the app under test.
pub fn is_devtools(t: &Target) -> bool {
    field(t, "url").starts_with("devtools://")
}

pub fn classify_role(ty: &str) -> &'static str {
    match ty {
        "page" => "page",
        "worker" | "service_worker" => "worker",
        "browser" => "browser",
        _ => "other",
    }
}

/// First non-DevTools candidate, else the first candidate.
pub fn prefer_app<'a>(candidates: &[&'a Target]) -> Option<&'a Target> {
    candidates
        .iter()
        .find(|t| !is_devtools(t))
        .or(candidates.first())
        .copied()
}

/// `pickPageTarget`: explicit id, else the preferred role (default page),
/// else any page, any debuggable target, or the first target.
pub fn pick_page<'a>(
    targets: &'a [Target],
    proc_id: &str,
    target_id: Option<&str>,
    role: &str,
) -> Result<&'a Target> {
    if targets.is_empty() {
        bail!("No CDP targets available for process {proc_id}");
    }
    if let Some(want) = target_id {
        return match targets.iter().find(|t| id(t) == want) {
            Some(t) => Ok(t),
            None => bail!("Target {want} not found"),
        };
    }
    if role != "any" {
        let matching: Vec<&Target> = targets
            .iter()
            .filter(|t| classify_role(ty(t)) == role)
            .collect();
        if let Some(t) = prefer_app(&matching) {
            return Ok(t);
        }
    }
    Ok(targets
        .iter()
        .find(|t| ty(t) == "page")
        .or_else(|| targets.iter().find(|t| ws_url(t).is_some()))
        .unwrap_or(&targets[0]))
}

pub fn pick_by_role<'a>(
    targets: &'a [Target],
    proc_id: &str,
    role: &str,
    target_id: Option<&str>,
) -> Result<&'a Target> {
    if target_id.is_some() {
        return pick_page(targets, proc_id, target_id, "any");
    }
    let matching: Vec<&Target> = targets
        .iter()
        .filter(|t| classify_role(ty(t)) == role)
        .collect();
    match prefer_app(&matching) {
        Some(t) => Ok(t),
        None => bail!("No {role} target found for process {proc_id}"),
    }
}

static RE_DEBUG_PORT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)--remote-debugging-port(?:=|\s+)(\d+)|remote-debugging-port[=:](\d+)").unwrap()
});
static RE_INSPECT_PORT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)--inspect(?:=|\s+)(\d+)").unwrap());

fn valid_port(digits: &str) -> Option<u16> {
    digits
        .parse::<u32>()
        .ok()
        .filter(|p| (1..=65535).contains(p))
        .map(|p| p as u16)
}

pub fn parse_debug_port(command: &str) -> Option<u16> {
    let c = RE_DEBUG_PORT.captures(command)?;
    valid_port(c.get(1).or(c.get(2))?.as_str())
}

pub fn parse_inspect_port(command: &str) -> Option<u16> {
    valid_port(RE_INSPECT_PORT.captures(command)?.get(1)?.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn t(v: Value) -> Target {
        v.as_object().unwrap().clone()
    }

    fn list(vs: Vec<Value>) -> Vec<Target> {
        vs.into_iter().map(t).collect()
    }

    #[test]
    fn roles() {
        assert_eq!(classify_role("page"), "page");
        assert_eq!(classify_role("service_worker"), "worker");
        assert_eq!(classify_role("browser"), "browser");
        assert_eq!(classify_role("Page"), "other");
        assert_eq!(classify_role("iframe"), "other");
    }

    #[test]
    fn pick_page_prefers_app_over_devtools() {
        let ts = list(vec![
            json!({"id": "dt", "type": "page", "url": "devtools://devtools/x"}),
            json!({"id": "app", "type": "page", "url": "file:///app/index.html"}),
        ]);
        assert_eq!(id(pick_page(&ts, "p", None, "page").unwrap()), "app");
        assert_eq!(id(pick_page(&ts, "p", Some("dt"), "page").unwrap()), "dt");
        assert_eq!(id(pick_by_role(&ts, "p", "page", None).unwrap()), "app");
    }

    #[test]
    fn pick_page_falls_back() {
        let only_dt = list(vec![
            json!({"id": "dt", "type": "page", "url": "devtools://x"}),
        ]);
        assert_eq!(id(pick_page(&only_dt, "p", None, "page").unwrap()), "dt");
        let ws = list(vec![
            json!({"id": "a", "type": "other"}),
            json!({"id": "b", "type": "other", "webSocketDebuggerUrl": "ws://x"}),
        ]);
        assert_eq!(id(pick_page(&ws, "p", None, "page").unwrap()), "b");
        let first = list(vec![
            json!({"id": "a", "type": "x"}),
            json!({"id": "b", "type": "y"}),
        ]);
        assert_eq!(id(pick_page(&first, "p", None, "page").unwrap()), "a");
        let w = list(vec![
            json!({"id": "a", "type": "x"}),
            json!({"id": "w", "type": "worker"}),
        ]);
        assert_eq!(id(pick_page(&w, "p", None, "worker").unwrap()), "w");
        assert_eq!(id(pick_page(&w, "p", None, "any").unwrap()), "a");
    }

    #[test]
    fn pick_errors() {
        let e = pick_page(&[], "p1", None, "page").unwrap_err();
        assert_eq!(e.message, "No CDP targets available for process p1");
        let ts = list(vec![json!({"id": "a", "type": "page"})]);
        assert_eq!(
            pick_page(&ts, "p1", Some("zz"), "page")
                .unwrap_err()
                .message,
            "Target zz not found"
        );
        assert_eq!(
            pick_by_role(&ts, "p1", "worker", None).unwrap_err().message,
            "No worker target found for process p1"
        );
        assert!(pick_by_role(&[], "p1", "page", None).is_err());
    }

    #[test]
    fn port_parsing() {
        assert_eq!(
            parse_debug_port("electron --remote-debugging-port=9222 ."),
            Some(9222)
        );
        assert_eq!(
            parse_debug_port("electron --remote-debugging-port 9333"),
            Some(9333)
        );
        assert_eq!(
            parse_debug_port("ELECTRON --REMOTE-DEBUGGING-PORT=9444"),
            Some(9444)
        );
        assert_eq!(parse_debug_port("electron ."), None);
        assert_eq!(parse_debug_port("--remote-debugging-port="), None);
        assert_eq!(parse_debug_port("--remote-debugging-port=0"), None);
        assert_eq!(parse_debug_port("--remote-debugging-port=70000"), None);
        assert_eq!(parse_inspect_port("electron --inspect=9229 ."), Some(9229));
        assert_eq!(parse_inspect_port("electron --inspect 9230"), Some(9230));
        assert_eq!(parse_inspect_port("--INSPECT=9231"), Some(9231));
        assert_eq!(parse_inspect_port("electron ."), None);
        assert_eq!(parse_inspect_port("--inspect=0"), None);
        assert_eq!(parse_inspect_port("--inspect=65536"), None);
    }
}

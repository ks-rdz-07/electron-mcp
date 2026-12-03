//! `{{secret:NAME}}` / `{{env.NAME}}` in tool arguments, and masking of the
//! resolved values in later output. Port of the secret helpers in
//! process-manager.ts.

use crate::bail;
use crate::runtime::util::Result;
use regex::{Captures, Regex};
use serde_json::{Map, Value};
use std::sync::LazyLock;

static RE_SECRET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{\{secret:([A-Za-z0-9_]+)\}\}").unwrap());

pub const REDACTED: &str = "[REDACTED]";

/// Look up an environment variable for `{{secret:X}}` / `{{env.X}}`.
pub type Env<'a> = &'a (dyn Fn(&str) -> Option<String> + Sync);

pub fn process_env(name: &str) -> Option<String> {
    std::env::var_os(name).map(|v| v.to_string_lossy().into_owned())
}

/// Read an environment variable named in tool arguments. Only ELECTRON_MCP_*
/// names are allowed: tool arguments come from an agent that a hostile page
/// can steer, and the server inherits the client's credentials.
pub fn read_script_env(name: &str, env: Env) -> Result<Option<String>> {
    if !name.starts_with("ELECTRON_MCP_") {
        bail!(
            "Only ELECTRON_MCP_* environment variables can be read from tool arguments, not \"{name}\""
        );
    }
    Ok(env(name))
}

/// Replace every `{{secret:NAME}}`: (resolved text, text with `[REDACTED]`).
pub fn resolve_placeholders(
    text: &str,
    on_secret: &mut dyn FnMut(&str),
) -> Result<(String, String)> {
    let mut err = None;
    let mut found = false;
    let resolved = RE_SECRET.replace_all(text, |c: &Captures| {
        if err.is_some() {
            return String::new();
        }
        let name = &c[1];
        match read_script_env(name, &process_env) {
            Err(e) => {
                err = Some(e);
                String::new()
            }
            Ok(None) => {
                err = Some(
                    format!("Secret environment variable \"{name}\" is not defined in process.env")
                        .into(),
                );
                String::new()
            }
            Ok(Some(v)) => {
                found = true;
                if !v.is_empty() {
                    on_secret(&v);
                }
                v
            }
        }
    });
    if let Some(e) = err {
        return Err(e);
    }
    let masked = if found {
        RE_SECRET.replace_all(text, REDACTED).into_owned()
    } else {
        text.to_string()
    };
    Ok((resolved.into_owned(), masked))
}

pub fn redact_str(text: &str, secrets: &[String]) -> String {
    let mut out = text.to_string();
    for s in secrets.iter().filter(|s| !s.is_empty()) {
        out = out.replace(s.as_str(), REDACTED);
    }
    out
}

pub fn redact_deep(v: &Value, secrets: &[String]) -> Value {
    if secrets.is_empty() {
        return v.clone();
    }
    match v {
        Value::String(s) => Value::String(redact_str(s, secrets)),
        Value::Array(a) => Value::Array(a.iter().map(|x| redact_deep(x, secrets)).collect()),
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, x)| (k.clone(), redact_deep(x, secrets)))
                .collect::<Map<String, Value>>(),
        ),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(name: &str) -> Option<String> {
        match name {
            "ELECTRON_MCP_SECRET_T" => Some("s3cret".into()),
            "CLOUD_KEY" => Some("AKIA-should-not-leak".into()),
            _ => None,
        }
    }

    #[test]
    fn only_electron_mcp_names_are_readable() {
        let e = read_script_env("CLOUD_KEY", &env).unwrap_err();
        assert!(e.message.contains("ELECTRON_MCP_"), "{e}");
        assert_eq!(
            read_script_env("ELECTRON_MCP_SECRET_T", &env).unwrap(),
            Some("s3cret".into())
        );
        assert_eq!(read_script_env("ELECTRON_MCP_UNSET_T", &env).unwrap(), None);
    }

    #[test]
    fn placeholders_resolve_and_mask() {
        // SAFETY: test-only variable with a unique name.
        unsafe { std::env::set_var("ELECTRON_MCP_SECRET_PLACEHOLDER_T", "pw1") };
        let mut seen = Vec::new();
        let (r, m) =
            resolve_placeholders("t={{secret:ELECTRON_MCP_SECRET_PLACEHOLDER_T}}", &mut |s| {
                seen.push(s.to_string())
            })
            .unwrap();
        assert_eq!((r.as_str(), m.as_str()), ("t=pw1", "t=[REDACTED]"));
        assert_eq!(seen, ["pw1"]);
        let e = resolve_placeholders("{{secret:PATH}}", &mut |_| {}).unwrap_err();
        assert!(e.message.contains("ELECTRON_MCP_"), "{e}");
        let e = resolve_placeholders("{{secret:ELECTRON_MCP_NOPE_T}}", &mut |_| {}).unwrap_err();
        assert_eq!(
            e.message,
            "Secret environment variable \"ELECTRON_MCP_NOPE_T\" is not defined in process.env"
        );
        let (r, m) = resolve_placeholders("plain", &mut |_| {}).unwrap();
        assert_eq!((r.as_str(), m.as_str()), ("plain", "plain"));
    }

    #[test]
    fn redaction_masks_nested_strings_not_keys() {
        let s = vec!["pw1".to_string()];
        let v = serde_json::json!({ "pw1": ["a pw1 b", 3, { "x": "pw1pw1" }] });
        assert_eq!(
            redact_deep(&v, &s),
            serde_json::json!({ "pw1": ["a [REDACTED] b", 3, { "x": "[REDACTED][REDACTED]" }] })
        );
    }
}

//! Accessibility snapshot, element refs (`e1`, `e12`) and actions by
//! accessible name. Port of getAccessibilitySnapshot, matchAxNode,
//! boxCenterForBackendNode, clickByAx and typeByAx (power-tools.ts) and
//! resolveBackendNodeFromRef (desktop-tools.ts).

use crate::bail;
use crate::runtime::page::{self, page_target};
use crate::runtime::process::{Proc, cdp};
use crate::runtime::targets;
use crate::runtime::util::{Obj, Result, num};
use serde_json::{Value, json};
use std::sync::Arc;

pub const DEFAULT_AX_NODES: usize = 400;

pub struct Snapshot {
    pub target_id: String,
    pub truncated: bool,
    pub nodes: Vec<Value>,
}

impl Snapshot {
    pub fn to_json(&self) -> Value {
        json!({
            "targetId": self.target_id,
            "nodeCount": self.nodes.len(),
            "truncated": self.truncated,
            "nodes": self.nodes,
        })
    }
}

pub async fn snapshot(
    p: &Arc<Proc>,
    depth: Option<i64>,
    target_id: Option<&str>,
    max_nodes: usize,
) -> Result<Snapshot> {
    let target = page_target(p, target_id, "page").await?;
    let tid = targets::id(&target).to_string();
    cdp(p, &tid, "Accessibility.enable", json!({})).await?;
    let params = depth.map_or(json!({}), |d| json!({ "depth": d }));
    let r = cdp(p, &tid, "Accessibility.getFullAXTree", params).await?;
    let raw = r["nodes"].as_array().cloned().unwrap_or_default();
    let truncated = raw.len() > max_nodes;
    let mut st = p.st.lock().unwrap();
    let nodes = raw
        .iter()
        .take(max_nodes)
        .enumerate()
        .map(|(i, n)| {
            let r#ref = format!("e{}", i + 1);
            let backend = n["backendDOMNodeId"].as_i64().filter(|b| *b != 0);
            if let Some(b) = backend {
                st.ax_refs.insert(r#ref.clone(), b);
                st.ax_refs.insert(b.to_string(), b);
            }
            let s = |v: &Value| v.as_str().map(String::from);
            Obj::new()
                .set("ref", r#ref)
                .opt("nodeId", n.get("nodeId").cloned())
                .opt("role", s(&n["role"]["value"]))
                .opt("name", s(&n["name"]["value"]))
                .opt("description", s(&n["description"]["value"]))
                .opt("backendDOMNodeId", n.get("backendDOMNodeId").cloned())
                .opt("ignored", n.get("ignored").cloned())
                .build()
        })
        .collect();
    Ok(Snapshot {
        target_id: tid,
        truncated,
        nodes,
    })
}

fn lower(n: &Value, k: &str) -> String {
    n[k].as_str().unwrap_or("").trim().to_lowercase()
}

/// The best node for a name (and optional role): exact name, then name
/// substring, then exact description, then description substring.
pub fn match_node<'a>(
    nodes: &'a [Value],
    name: &str,
    role: Option<&str>,
    exact: bool,
) -> Option<&'a Value> {
    let want = name.trim().to_lowercase();
    let role = role.map(|r| r.trim().to_lowercase());
    if want.is_empty() {
        return None;
    }
    let mut best: Option<(&Value, u8)> = None;
    for node in nodes {
        if node["ignored"] == true || node["backendDOMNodeId"].is_null() {
            continue;
        }
        if role
            .as_ref()
            .is_some_and(|r| node["role"].as_str().unwrap_or("").to_lowercase() != *r)
        {
            continue;
        }
        let (n, d) = (lower(node, "name"), lower(node, "description"));
        let score = if n == want {
            4
        } else if !exact && n.contains(&want) {
            3
        } else if d == want {
            2
        } else if !exact && d.contains(&want) {
            1
        } else {
            0
        };
        if score > 0 && best.is_none_or(|(_, s)| score > s) {
            best = Some((node, score));
        }
    }
    best.map(|(n, _)| n)
}

fn hint(nodes: &[Value]) -> String {
    let nonempty = |v: &Value| v.as_str().is_some_and(|s| !s.is_empty());
    nodes
        .iter()
        .filter(|n| n["ignored"] != true && (nonempty(&n["name"]) || nonempty(&n["role"])))
        .take(12)
        .map(|n| {
            format!(
                "{}:{}",
                n["role"].as_str().unwrap_or("?"),
                n["name"].as_str().unwrap_or("")
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Resolve `e12`, `12` or `E12` to a backend node id, refreshing the
/// snapshot once when the ref is not cached.
pub async fn resolve_ref(p: &Arc<Proc>, r#ref: &str, target_id: Option<&str>) -> Result<i64> {
    let normalized = r#ref.trim().to_string();
    let stripped = normalized
        .strip_prefix(['e', 'E'])
        .unwrap_or(&normalized)
        .to_string();
    let numeric = !stripped.is_empty() && stripped.bytes().all(|b| b.is_ascii_digit());
    let lookup = |p: &Proc, keys: &[String]| {
        let st = p.st.lock().unwrap();
        keys.iter().find_map(|k| st.ax_refs.get(k).copied())
    };
    let parsed = numeric.then(|| stripped.trim_start_matches('0').to_string());
    let mut keys = vec![
        normalized.clone(),
        stripped.clone(),
        format!("e{stripped}"),
        format!("E{stripped}"),
    ];
    if let Some(n) = &parsed {
        keys.push(if n.is_empty() { "0".into() } else { n.clone() });
    }
    if let Some(id) = lookup(p, &keys) {
        return Ok(id);
    }
    let snap = snapshot(p, None, target_id, 2000).await?;
    if let Some(id) = lookup(p, &[normalized.clone(), stripped.clone()]) {
        return Ok(id);
    }
    if numeric
        && let Ok(want) = stripped.parse::<i64>()
        && snap
            .nodes
            .iter()
            .any(|n| n["backendDOMNodeId"].as_i64() == Some(want))
    {
        p.st.lock().unwrap().ax_refs.insert(normalized, want);
        return Ok(want);
    }
    bail!(
        "Accessibility ref \"{}\" not found. Run 'snapshot' to view available interactive elements and refs.",
        r#ref
    )
}

/// Center of a backend node's content box, scrolled into view first.
pub async fn box_center(p: &Arc<Proc>, tid: &str, backend: i64) -> Result<(f64, f64)> {
    cdp(p, tid, "DOM.enable", json!({})).await?;
    let described = cdp(
        p,
        tid,
        "DOM.describeNode",
        json!({ "backendNodeId": backend }),
    )
    .await?;
    let node_id = described["node"]["nodeId"].as_i64().filter(|n| *n != 0);
    if let Some(n) = node_id {
        let _ = cdp(p, tid, "DOM.scrollIntoViewIfNeeded", json!({ "nodeId": n })).await;
    }
    let params = match node_id {
        Some(n) => json!({ "nodeId": n }),
        None => json!({ "backendNodeId": backend }),
    };
    let model = cdp(p, tid, "DOM.getBoxModel", params).await?;
    let quad: Vec<f64> = model["model"]["content"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_f64).collect())
        .unwrap_or_default();
    if quad.len() < 8 {
        bail!("No box model for backend node {backend}");
    }
    Ok((
        (quad[0] + quad[2] + quad[4] + quad[6]) / 4.0,
        (quad[1] + quad[3] + quad[5] + quad[7]) / 4.0,
    ))
}

/// `Math.round`.
pub fn round(f: f64) -> f64 {
    (f + 0.5).floor()
}

pub async fn mouse_click(p: &Arc<Proc>, tid: &str, x: f64, y: f64, button: &str) -> Result<()> {
    for ty in ["mousePressed", "mouseReleased"] {
        cdp(
            p,
            tid,
            "Input.dispatchMouseEvent",
            json!({ "type": ty, "x": num(x), "y": num(y), "button": button, "clickCount": 1 }),
        )
        .await?;
    }
    Ok(())
}

async fn resolve_target(
    p: &Arc<Proc>,
    name: &str,
    role: Option<&str>,
    exact: bool,
    target_id: Option<&str>,
) -> Result<(String, Value)> {
    let snap = snapshot(p, None, target_id, 2000).await?;
    match match_node(&snap.nodes, name, role, exact) {
        Some(n) if n["backendDOMNodeId"].as_i64().is_some() => Ok((snap.target_id, n.clone())),
        _ => {
            let h = hint(&snap.nodes);
            bail!(
                "No accessibility node matching name \"{name}\"{}{}",
                role.map(|r| format!(" role \"{r}\"")).unwrap_or_default(),
                if h.is_empty() {
                    String::new()
                } else {
                    format!(". Nearby: {h}")
                }
            )
        }
    }
}

pub async fn click_by_ax(
    p: &Arc<Proc>,
    name: &str,
    role: Option<&str>,
    exact: bool,
    button: &str,
    target_id: Option<&str>,
) -> Result<Value> {
    let (tid, node) = resolve_target(p, name, role, exact, target_id).await?;
    let backend = node["backendDOMNodeId"].as_i64().unwrap_or(0);
    let (x, y) = box_center(p, &tid, backend).await?;
    let (x, y) = (round(x), round(y));
    mouse_click(p, &tid, x, y, button).await?;
    Ok(Obj::new()
        .set("processId", p.id.as_str())
        .set("targetId", tid)
        .opt("name", node.get("name").cloned())
        .opt("role", node.get("role").cloned())
        .set("x", num(x))
        .set("y", num(y))
        .set("backendDOMNodeId", backend)
        .build())
}

pub const CLEAR_ACTIVE: &str = r#"(() => {
				const el = document.activeElement;
				if (!el) return false;
				if ("value" in el) el.value = "";
				else el.textContent = "";
				el.dispatchEvent(new Event("input", { bubbles: true }));
				return true;
			})()"#;

pub async fn type_by_ax(
    p: &Arc<Proc>,
    name: &str,
    text: &str,
    role: Option<&str>,
    exact: bool,
    clear: bool,
    target_id: Option<&str>,
) -> Result<Value> {
    let (tid, node) = resolve_target(p, name, role, exact, target_id).await?;
    cdp(
        p,
        &tid,
        "DOM.focus",
        json!({ "backendNodeId": node["backendDOMNodeId"] }),
    )
    .await?;
    if clear {
        page::eval_value(p, &tid, CLEAR_ACTIVE).await?;
    }
    if !text.is_empty() {
        cdp(p, &tid, "Input.insertText", json!({ "text": text })).await?;
    }
    Ok(Obj::new()
        .set("processId", p.id.as_str())
        .set("targetId", tid)
        .opt("name", node.get("name").cloned())
        .opt("role", node.get("role").cloned())
        .set("typed", text)
        .build())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn match_prefers_exact_name_then_substring_then_description() {
        let nodes = vec![
            json!({ "role": "button", "name": "Go back", "backendDOMNodeId": 1 }),
            json!({ "role": "button", "name": "Go", "backendDOMNodeId": 2 }),
            json!({ "role": "link", "name": "x", "description": "go", "backendDOMNodeId": 3 }),
            json!({ "role": "button", "name": "Go", "ignored": true, "backendDOMNodeId": 4 }),
            json!({ "role": "button", "name": "Go" }),
        ];
        assert_eq!(
            match_node(&nodes, " go ", None, false).unwrap()["backendDOMNodeId"],
            2
        );
        assert_eq!(
            match_node(&nodes, "back", None, false).unwrap()["backendDOMNodeId"],
            1
        );
        assert!(match_node(&nodes, "back", None, true).is_none());
        assert_eq!(
            match_node(&nodes, "go", Some("LINK"), false).unwrap()["backendDOMNodeId"],
            3
        );
        assert!(match_node(&nodes, "", None, false).is_none());
    }

    #[test]
    fn hint_lists_named_nodes() {
        let nodes = vec![
            json!({ "role": "button", "name": "Go" }),
            json!({ "ignored": true, "role": "x" }),
            json!({ "name": "only-name" }),
        ];
        assert_eq!(hint(&nodes), "button:Go, ?:only-name");
    }
}

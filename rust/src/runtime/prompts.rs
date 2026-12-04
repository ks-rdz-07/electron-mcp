//! MCP prompts: the six workflows of the Node server's tools/prompts.ts.

use serde_json::{Map, Value, json};
use std::sync::LazyLock;

struct Arg {
    name: &'static str,
    description: Option<&'static str>,
    required: bool,
}

/// Looks up a prompt argument by name (empty when absent).
type Args<'a> = dyn Fn(&str) -> String + 'a;

struct Spec {
    name: &'static str,
    description: &'static str,
    args: &'static [Arg],
    text: fn(&Args) -> String,
}

const fn arg(name: &'static str, description: Option<&'static str>, required: bool) -> Arg {
    Arg {
        name,
        description,
        required,
    }
}

static SPECS: [Spec; 6] = [
    Spec {
        name: "debug_blank_window",
        description: "Workflow for diagnosing a blank or white Electron window",
        args: &[arg(
            "processId",
            Some("Managed process id from start_app or attach"),
            true,
        )],
        text: |a| {
            format!(
                "Diagnose a blank/white Electron window for process {}.
1. Call vision for a screenshot plus console errors and network failures.
2. Call get_console_messages (level=error), get_audit_issues, and get_logs.
3. Call snapshot if the accessibility tree explains an empty shell.
4. Call get_dom / query_selector only if you still need raw markup.
5. Summarize likely causes (renderer crash, failed load URL, CSP, route error) and next fixes.",
                a("processId")
            )
        },
    },
    Spec {
        name: "find_renderer_exception",
        description: "Workflow for finding renderer exceptions and console errors",
        args: &[arg("processId", None, true)],
        text: |a| {
            format!(
                "Find renderer exceptions for process {}.
1. Call vision, then get_console_messages (level=error).
2. If the buffer is empty, reproduce the bug and call get_console_messages again.
3. Use get_network_log and get_response_body for failed requests.
4. Report stack/text, targetId, and suggested fix.",
                a("processId")
            )
        },
    },
    Spec {
        name: "ui_smoke_check",
        description: "Workflow for a quick interactive UI smoke check in an Electron window",
        args: &[
            arg("processId", None, true),
            arg(
                "selector",
                Some("Primary interactive CSS selector, e.g. a button or input"),
                true,
            ),
        ],
        text: |a| {
            format!(
                "Run a quick UI smoke check for process {}.
1. vision to see the window, console errors, and failed requests.
2. wait_for selector={}.
3. If selector is an input, type_text a sample value; if a button, click or click_ax it. Use hover or drag when the control needs them.
4. assert_ui for the expected text or selector. screenshot only if the assertion is unclear.
5. get_console_messages(level=error) and summarize pass/fail.",
                a("processId"),
                a("selector")
            )
        },
    },
    Spec {
        name: "attach_and_screenshot",
        description: "Find or attach to an Electron app, then screenshot and collect console errors",
        args: &[
            arg(
                "processId",
                Some("Existing managed process id, if already attached"),
                false,
            ),
            arg(
                "debugPort",
                Some("Known remote-debugging port to attach to, if any"),
                false,
            ),
        ],
        text: |a| {
            let mut hints = Vec::new();
            if !a("processId").is_empty() {
                hints.push(format!("Known processId: {}.", a("processId")));
            }
            if !a("debugPort").is_empty() {
                hints.push(format!("Known debugPort: {}.", a("debugPort")));
            }
            let hints = hints.join(" ");
            let sep = if hints.is_empty() { "" } else { " " };
            format!(
                "Attach to a running Electron app and capture its UI + errors.{sep}{hints}
1. If processId is given, use list_apps / diagnose to confirm it is running; otherwise if debugPort is given, call attach with that port; else call find_apps (and discover_apps if needed) then attach or attach_by_pid.
2. Call vision on a page target.
3. Call get_console_messages(level=error) and summarize any exceptions.
4. Report processId, debugPort, what the window shows, and the error summary."
            )
        },
    },
    Spec {
        name: "vision_then_act",
        description: "Agent loop: vision \u{2192} snapshot \u{2192} act \u{2192} verify (screenshot/diff)",
        args: &[
            arg("processId", None, true),
            arg(
                "goal",
                Some("What the agent should accomplish in the Electron UI"),
                true,
            ),
        ],
        text: |a| {
            format!(
                "Goal: {}
Process: {}

Agent loop (prefer tools over guessing):
1. vision \u{2014} one-shot screenshot + console errors + network failures.
2. snapshot \u{2014} accessibility tree for roles/names to choose selectors.
3. Act \u{2014} click_ax / type_ax by accessible name, or wait_for / click / type_text / press_key / navigate.
4. Verify \u{2014} assert_ui, screenshot, or diff_screenshot; re-check get_console_messages.
5. If stuck \u{2014} webcontents_topology, main_state / ipc_tap, perf_audit.
6. Summarize what changed and remaining risks.",
                a("goal"),
                a("processId")
            )
        },
    },
    Spec {
        name: "ax_then_assert",
        description: "Agent loop: snapshot \u{2192} click_ax/type_ax \u{2192} assert_ui (accessibility-first)",
        args: &[
            arg("processId", None, true),
            arg(
                "goal",
                Some("What the agent should accomplish in the Electron UI"),
                true,
            ),
        ],
        text: |a| {
            format!(
                "Goal: {}
Process: {}

Accessibility-first loop:
1. snapshot \u{2014} read roles and accessible names.
2. Act with click_ax / type_ax using those names (CSS click/type_text only if AX matching fails).
3. If a fetch is involved, network_stub or wait_network_idle as needed.
4. If alert/confirm/prompt can appear, handle_dialog before the action.
5. assert_ui with the expected title, text, selector, or expression.
6. Summarize pass/fail from assert_ui checks.",
                a("goal"),
                a("processId")
            )
        },
    },
];

/// `prompts/list`, in the shape the Node server sends.
pub static PROMPTS: LazyLock<Vec<Value>> = LazyLock::new(|| {
    SPECS
        .iter()
        .map(|s| {
            let args: Vec<Value> = s
                .args
                .iter()
                .map(|a| {
                    let mut o = Map::new();
                    o.insert("name".into(), a.name.into());
                    if let Some(d) = a.description {
                        o.insert("description".into(), d.into());
                    }
                    o.insert("required".into(), a.required.into());
                    Value::Object(o)
                })
                .collect();
            json!({ "name": s.name, "description": s.description, "arguments": args })
        })
        .collect()
});

pub enum PromptError {
    NotFound,
    /// `Required at <argument>` lines, one per missing argument.
    Invalid(String),
}

/// The text of a prompt for the given string arguments.
pub fn get(name: &str, args: Option<&Map<String, Value>>) -> Result<String, PromptError> {
    let spec = SPECS
        .iter()
        .find(|s| s.name == name)
        .ok_or(PromptError::NotFound)?;
    let value = |k: &str| args.and_then(|m| m.get(k)).and_then(Value::as_str);
    let missing: Vec<String> = spec
        .args
        .iter()
        .filter(|a| a.required && value(a.name).is_none())
        .map(|a| format!("Required at {}", a.name))
        .collect();
    if !missing.is_empty() {
        return Err(PromptError::Invalid(missing.join("\n")));
    }
    Ok((spec.text)(&|k| value(k).unwrap_or("").to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_the_six_prompts() {
        assert_eq!(PROMPTS.len(), 6);
        assert_eq!(PROMPTS[3]["arguments"][0]["required"], false);
        assert!(PROMPTS[1]["arguments"][0].get("description").is_none());
    }

    #[test]
    fn missing_arguments_are_named_and_hints_are_optional() {
        let Err(PromptError::Invalid(m)) = get("ui_smoke_check", None) else {
            panic!("expected invalid");
        };
        assert_eq!(m, "Required at processId\nRequired at selector");
        let none = get("attach_and_screenshot", None).ok().unwrap();
        assert!(
            none.starts_with("Attach to a running Electron app and capture its UI + errors.\n1.")
        );
        let args: Map<String, Value> =
            serde_json::from_value(json!({ "processId": "p", "debugPort": "9222" })).unwrap();
        let some = get("attach_and_screenshot", Some(&args)).ok().unwrap();
        assert!(some.contains("errors. Known processId: p. Known debugPort: 9222.\n1."));
    }
}

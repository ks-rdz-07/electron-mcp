//! `electron_knowledge_version`: which Electron releases the embedded
//! knowledge covers.

use super::js::Args;
use super::*;

pub const KNOWLEDGE_VERSION_TOOL_NAME: &str = "electron_knowledge_version";

pub fn knowledge_version(_input: Args) -> String {
    [
        "# Electron MCP Knowledge Metadata".to_string(),
        String::new(),
        format!("- **Last verified:** {LAST_VERIFIED}"),
        format!("- **Electron stable at verification:** v{ELECTRON_STABLE}"),
        format!("- **Supported version range:** v{SUPPORTED_MIN} - v{SUPPORTED_MAX}"),
        String::new(),
        "## Sources".into(),
        String::new(),
        format!("- Breaking changes: {SOURCE_BREAKING_CHANGES}"),
        format!("- Security recommendations: {SOURCE_SECURITY}"),
        format!("- Performance anti-patterns: {SOURCE_PERFORMANCE}"),
        format!("- Release notes: {SOURCE_RELEASES}"),
        String::new(),
        "## Scope".into(),
        String::new(),
        "The embedded data covers:".into(),
        "- Breaking changes and deprecated APIs across the supported version range".into(),
        "- Security recommendations from the official checklist (19 of 20 items; the 20th, session permission handling, needs runtime context)".into(),
        "- Performance anti-patterns (7 items)".into(),
        "- Concept explanations (process model, contextIsolation, sandbox, IPC, ASAR, fuses, code signing, build tools)".into(),
        String::new(),
        "If the Electron stable version is higher than the one above, advice from other tools may be missing the most recent breaking changes. Cross-check with the official release notes for any version newer than the verified one.".into(),
    ]
    .join("\n")
}

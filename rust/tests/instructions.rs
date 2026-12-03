//! Port of src/knowledge/instructions.test.ts.

use electronjs_desktop_mcp_tool::knowledge::{SERVER_INSTRUCTIONS, TOOLS, js};
use std::collections::HashSet;

// Some MCP hosts drop a server's instructions past 2000 bytes.
const MAX_INSTRUCTIONS_BYTES: usize = 2000;

#[test]
fn stays_under_the_byte_ceiling() {
    let bytes = SERVER_INSTRUCTIONS.len();
    assert!(bytes > 0, "instructions must not be empty");
    assert!(
        bytes < MAX_INSTRUCTIONS_BYTES,
        "instructions are {bytes} bytes"
    );
}

#[test]
fn is_plain_ascii() {
    assert!(
        SERVER_INSTRUCTIONS
            .bytes()
            .all(|b| b == b'\n' || (0x20..=0x7e).contains(&b))
    );
}

#[test]
fn names_every_registered_tool_and_nothing_else() {
    let registered: HashSet<&str> = TOOLS.iter().map(|t| t["name"].as_str().unwrap()).collect();
    let named: HashSet<&str> = js::re(r"\belectron_[a-z_]+", "")
        .find_iter(SERVER_INSTRUCTIONS)
        .map(|m| m.as_str())
        .collect();
    for n in &named {
        assert!(
            registered.contains(n),
            "instructions name an unknown tool: {n}"
        );
    }
    for n in &registered {
        assert!(named.contains(n), "instructions do not route to {n}");
    }
}

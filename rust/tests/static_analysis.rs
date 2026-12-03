//! Port of src/knowledge/static-analysis.test.ts.

use electronjs_desktop_mcp_tool::knowledge::js;
use electronjs_desktop_mcp_tool::knowledge::static_analysis::*;

// ── stripHtmlComments ──

#[test]
fn html_removes_a_comment_and_keeps_markup_byte_for_byte() {
    let html = r#"<head><!-- old: <meta http-equiv="Content-Security-Policy"> --><meta charset="utf-8"></head>"#;
    assert_eq!(
        strip_html_comments(html),
        r#"<head><meta charset="utf-8"></head>"#
    );
}

#[test]
fn html_removes_multiline_and_several_comments() {
    assert_eq!(strip_html_comments("a<!--\n one\n-->b<!-- two -->c"), "abc");
}

#[test]
fn html_closes_a_comment_at_the_first_closer() {
    assert_eq!(
        strip_html_comments("<!-- a --> <webview src='x'> -->"),
        " <webview src='x'> -->"
    );
}

#[test]
fn html_nested_looking_openers_stay_visible_as_rendered_text() {
    // Text `<!-`, an empty comment `<!---->`, then text `- secret -->`.
    let rendered = strip_html_comments("<!-<!---->- secret -->");
    assert_eq!(rendered, "<!-- secret -->");
    assert!(rendered.contains("secret"));
}

#[test]
fn html_accepts_bang_closer_and_empty_comments() {
    assert_eq!(strip_html_comments("a<!-- x --!>b"), "ab");
    assert_eq!(strip_html_comments("a<!-->b"), "ab");
    assert_eq!(strip_html_comments("a<!--->b"), "ab");
}

#[test]
fn html_unterminated_comment_runs_to_the_end() {
    assert_eq!(
        strip_html_comments("kept<!-- never closed <webview>"),
        "kept"
    );
}

#[test]
fn html_without_comments_passes_through() {
    let html = r#"<meta http-equiv="Content-Security-Policy" content="default-src 'self'">"#;
    assert_eq!(strip_html_comments(html), html);
    assert_eq!(strip_html_comments(""), "");
}

// ── stripComments ──

#[test]
fn strip_comments_removes_line_comments() {
    let out = strip_comments("const x = 1; // this is a comment\nconst y = 2;");
    assert!(out.contains("const x = 1;"));
    assert!(out.contains("const y = 2;"));
    assert!(!out.contains("this is a comment"));
}

#[test]
fn strip_comments_removes_block_comments() {
    let out = strip_comments("before /* comment\nstill comment */ after");
    assert!(out.contains("before"));
    assert!(out.contains("after"));
    assert!(!out.contains("comment"));
}

#[test]
fn strip_comments_keeps_slashes_inside_strings() {
    let out = strip_comments(r#"const url = "https://example.com/path";"#);
    assert!(out.contains("https://example.com/path"), "got: {out}");
}

#[test]
fn strip_comments_keeps_block_opener_inside_strings() {
    let out = strip_comments(r#"const re = "/* not a comment */";"#);
    assert!(out.contains("/* not a comment */"), "got: {out}");
}

#[test]
fn strip_comments_preserves_escapes_inside_strings() {
    let out = strip_comments(r#"const x = "she said \"hi\""; // c"#);
    assert!(out.contains(r#""she said \"hi\"""#));
    assert!(!out.contains("// c"));
}

#[test]
fn strip_comments_preserves_template_literals() {
    let out = strip_comments("const x = `hello ${name}`; // c");
    assert!(out.contains("`hello ${name}`"));
    assert!(!out.contains("// c"));
}

#[test]
fn strip_comments_handles_unterminated_block_comment() {
    assert!(strip_comments("before /* never closes").starts_with("before"));
}

#[test]
fn strip_comments_handles_unterminated_string() {
    assert!(strip_comments(r#"const x = "never closes"#).starts_with("const x ="));
}

#[test]
fn strip_comments_keeps_non_ascii_text() {
    let out = strip_comments("const s = \"h\\é ü\"; // ✓ note\nconst t = '日本';");
    assert_eq!(out, "const s = \"h\\é ü\"; \nconst t = '日本';");
}

// ── stripCommentsAndStrings ──

#[test]
fn strip_strings_removes_comments_and_string_contents() {
    let out = strip_comments_and_strings(r#"const url = "https://example.com"; // c"#);
    assert!(!out.contains("https://example.com"));
    assert!(!out.contains("// c"));
    assert!(out.contains(r#""""#));
}

#[test]
fn strip_strings_removes_eval_inside_a_string() {
    let out = strip_comments_and_strings(
        r#"const help = "Don't use eval() unless you know what you're doing";"#,
    );
    assert!(!js::test(r"eval\s*\(", "", &out), "got: {out}");
}

#[test]
fn strip_strings_removes_eval_inside_a_comment() {
    let out = strip_comments_and_strings("// avoid eval() please\nconst x = 1;");
    assert!(!js::test(r"eval\s*\(", "", &out));
    assert!(out.contains("const x = 1;"));
}

#[test]
fn strip_strings_keeps_real_eval_calls() {
    let out = strip_comments_and_strings("function run(input) { return eval(input); }");
    assert!(js::test(r"eval\s*\(", "", &out), "got: {out}");
}

#[test]
fn strip_strings_keeps_newlines_inside_strings() {
    let out = strip_comments_and_strings("const x = \"line1\nline2\nline3\";");
    assert_eq!(out.matches('\n').count(), 2);
}

#[test]
fn strip_strings_handles_template_literals() {
    let out = strip_comments_and_strings("const x = `hello world`;");
    assert!(out.contains("``"));
    assert!(!out.contains("hello world"));
}

#[test]
fn strip_strings_handles_unterminated_string() {
    assert!(strip_comments_and_strings(r#"const x = "never closes"#).starts_with("const x ="));
}

// ── unsafeOpenExternalCallSites ──

#[test]
fn open_external_double_quoted_https_is_safe() {
    assert!(
        unsafe_open_external_call_sites(r#"shell.openExternal("https://example.com");"#).is_empty()
    );
}

#[test]
fn open_external_single_quoted_https_is_safe() {
    assert!(
        unsafe_open_external_call_sites("shell.openExternal('https://example.com/docs');")
            .is_empty()
    );
}

#[test]
fn open_external_plain_template_literal_is_safe() {
    assert!(
        unsafe_open_external_call_sites("shell.openExternal(`https://example.com/docs`);")
            .is_empty()
    );
}

#[test]
fn open_external_template_with_interpolation_is_flagged() {
    let out =
        unsafe_open_external_call_sites("shell.openExternal(`https://example.com/${userInput}`);");
    assert_eq!(out.len(), 1);
}

#[test]
fn open_external_non_https_literal_is_flagged() {
    assert_eq!(
        unsafe_open_external_call_sites(r#"shell.openExternal("file:///etc/passwd");"#).len(),
        1
    );
}

#[test]
fn open_external_variable_is_flagged() {
    assert_eq!(
        unsafe_open_external_call_sites("shell.openExternal(url);").len(),
        1
    );
}

#[test]
fn open_external_concatenation_is_flagged() {
    assert_eq!(
        unsafe_open_external_call_sites(r#"shell.openExternal("https://" + domain);"#).len(),
        1
    );
}

#[test]
fn has_unsafe_open_external_mirrors_call_sites() {
    assert!(!has_unsafe_open_external(
        r#"shell.openExternal("https://example.com");"#
    ));
    assert!(has_unsafe_open_external("shell.openExternal(url);"));
}

#[test]
fn open_external_literal_with_paren_and_comma_is_read_whole() {
    let out = unsafe_open_external_call_sites(
        r#"shell.openExternal("https://en.wikipedia.org/wiki/Foo_(bar),baz");"#,
    );
    assert!(out.is_empty(), "got: {out:?}");
}

// ── exposesRawIpcRenderer ──

#[test]
fn raw_ipc_flags_whole_object() {
    assert!(exposes_raw_ipc_renderer(
        r#"contextBridge.exposeInMainWorld("api", { ipcRenderer })"#
    ));
}

#[test]
fn raw_ipc_flags_bare_method_reference() {
    assert!(exposes_raw_ipc_renderer(
        r#"contextBridge.exposeInMainWorld("api", { send: ipcRenderer.send })"#
    ));
}

#[test]
fn raw_ipc_ignores_wrapped_invoke() {
    assert!(!exposes_raw_ipc_renderer(
        r#"contextBridge.exposeInMainWorld("api", { getData: () => ipcRenderer.invoke("d") })"#
    ));
}

#[test]
fn raw_ipc_ignores_unrelated_later_reference() {
    let code = [
        r#"contextBridge.exposeInMainWorld("api", { getData: () => ipcRenderer.invoke("d") });"#,
        "const debug = { contextBridge, ipcRenderer };",
    ]
    .join("\n");
    assert!(!exposes_raw_ipc_renderer(&code));
}

#[test]
fn raw_ipc_ignores_string_mentions() {
    let code = r#"contextBridge.exposeInMainWorld("api", { note: "wraps ipcRenderer, safely", get: () => ipcRenderer.invoke("d") })"#;
    assert!(!exposes_raw_ipc_renderer(code));
}

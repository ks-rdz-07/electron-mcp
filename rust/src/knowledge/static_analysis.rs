//! Lexical scrub utilities shared by the static-analysis tools.
//!
//! Regex-based static analysis has a recurring failure mode: a pattern matches
//! text inside a comment or string literal. These helpers give every tool the
//! same pre-scrub. They are lexical, not full JS parsers: they handle `//`,
//! block comments, `'...'`, `"..."` and `` `...` `` and skip escapes, but do
//! not tell a regex literal from a division.
//!
//! The scanners work on bytes. Every character they look for is ASCII, and in
//! UTF-8 a multi-byte character never contains an ASCII byte, so the result is
//! the same as scanning UTF-16 code units in JavaScript.

use super::js;

fn is_quote(c: u8) -> bool {
    c == b'\'' || c == b'"' || c == b'`'
}

/// Remove `//` and block comments while leaving string literals intact.
pub fn strip_comments(code: &str) -> String {
    let b = code.as_bytes();
    let n = b.len();
    let mut out = Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        let c = b[i];
        let next = b.get(i + 1).copied();
        if is_quote(c) {
            out.push(c);
            i += 1;
            while i < n {
                if b[i] == b'\\' && i + 1 < n {
                    out.extend_from_slice(&b[i..i + 2]);
                    i += 2;
                    continue;
                }
                out.push(b[i]);
                if b[i] == c {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if c == b'/' && next == Some(b'/') {
            while i < n && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if c == b'/' && next == Some(b'*') {
            i += 2;
            while i + 1 < n && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(n);
            continue;
        }
        out.push(c);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_default()
}

/// Remove comments AND the contents of string literals, keeping the quote
/// characters and any newlines inside the original string. Template-literal
/// interpolations are stripped with the rest of the template body.
pub fn strip_comments_and_strings(code: &str) -> String {
    let b = code.as_bytes();
    let n = b.len();
    let mut out = Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        let c = b[i];
        let next = b.get(i + 1).copied();
        if is_quote(c) {
            out.push(c);
            i += 1;
            while i < n {
                if b[i] == b'\\' && i + 1 < n {
                    i += 2;
                    continue;
                }
                if b[i] == c {
                    i += 1;
                    break;
                }
                if b[i] == b'\n' {
                    out.push(b'\n');
                }
                i += 1;
            }
            out.push(c);
            continue;
        }
        if c == b'/' && next == Some(b'/') {
            while i < n && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if c == b'/' && next == Some(b'*') {
            i += 2;
            while i + 1 < n && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(n);
            continue;
        }
        out.push(c);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_default()
}

/// A `shell.openExternal(arg)` argument is safe iff it is a complete string
/// literal starting with `https://`; a backtick literal must hold no `${`.
fn is_safe_https_literal(arg: &str) -> bool {
    let rest_is_space = |rest: &str| rest.chars().all(js::is_js_space);
    for q in ['\'', '"', '`'] {
        let prefix = format!("{q}https://");
        let Some(body) = arg.strip_prefix(prefix.as_str()) else {
            continue;
        };
        let Some(end) = body.find(q) else {
            return false;
        };
        if q == '`' && body[..end].contains("${") {
            return false;
        }
        return rest_is_space(&body[end + 1..]);
    }
    false
}

/// Index of the closing quote of the literal opening at `start`, or the last
/// index for an unterminated literal.
fn skip_string(b: &[u8], start: usize, quote: u8) -> usize {
    let mut i = start + 1;
    while i < b.len() {
        if b[i] == b'\\' {
            i += 2;
            continue;
        }
        if b[i] == quote {
            return i;
        }
        i += 1;
    }
    b.len() - 1
}

/// The first argument expression starting at `start`, up to a top-level comma
/// or the call's closing paren. Literals and nested brackets are opaque.
fn read_first_arg(code: &str, start: usize) -> &str {
    let b = code.as_bytes();
    let mut depth: i64 = 0;
    let mut i = start;
    while i < b.len() {
        let c = b[i];
        if is_quote(c) {
            i = skip_string(b, i, c) + 1;
            continue;
        }
        match c {
            b'(' | b'[' | b'{' => depth += 1,
            b')' => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            b']' | b'}' => depth -= 1,
            b',' if depth == 0 => break,
            _ => {}
        }
        i += 1;
    }
    &code[start..i.min(b.len())]
}

/// Remove HTML comments the way a browser reads them, in one left-to-right
/// pass: a comment opens at `<!--` and closes at the first `-->` or `--!>`;
/// `<!-->` and `<!--->` are empty comments; an unterminated comment runs to
/// the end. Text outside comments is copied through untouched.
pub fn strip_html_comments(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut i = 0;
    let n = html.len();
    while i < n {
        let Some(rel) = html[i..].find("<!--") else {
            out.push_str(&html[i..]);
            break;
        };
        let open = i + rel;
        out.push_str(&html[i..open]);
        let from = open + 4;
        if html[from..].starts_with('>') {
            i = from + 1;
            continue;
        }
        if html[from..].starts_with("->") {
            i = from + 2;
            continue;
        }
        let close_a = html[from..].find("-->").map(|p| p + from);
        let close_b = html[from..].find("--!>").map(|p| p + from);
        let close = match (close_a, close_b) {
            (Some(a), Some(b)) if a <= b => Some((a, 3)),
            (Some(a), None) => Some((a, 3)),
            (_, Some(b)) => Some((b, 4)),
            (None, None) => None,
        };
        match close {
            Some((pos, len)) => i = pos + len,
            None => break,
        }
    }
    out
}

/// The first argument of every `shell.openExternal(arg)` call that is NOT a
/// hardcoded safe https string literal. Pass comment-stripped code.
pub fn unsafe_open_external_call_sites(code: &str) -> Vec<String> {
    let call_re = js::re(r"shell\.openExternal\s*\(\s*", "");
    let mut unsafe_args = Vec::new();
    let mut last = 0;
    while last <= code.len() {
        let Some(m) = call_re.find_at(code, last) else {
            break;
        };
        let arg = js::trim(read_first_arg(code, m.end()));
        if !arg.is_empty() && !is_safe_https_literal(arg) {
            unsafe_args.push(arg.to_string());
        }
        // Skip past the argument so a literal containing the call can't loop.
        last = m.end() + arg.len().max(1);
        while last < code.len() && !code.is_char_boundary(last) {
            last += 1;
        }
    }
    unsafe_args
}

pub fn has_unsafe_open_external(code: &str) -> bool {
    !unsafe_open_external_call_sites(code).is_empty()
}

/// Index just past the `)` matching the `(` at `open`, or `code.len()`.
fn matching_paren(b: &[u8], open: usize) -> usize {
    let mut depth: i64 = 0;
    let mut i = open;
    while i < b.len() {
        let c = b[i];
        if is_quote(c) {
            i = skip_string(b, i, c) + 1;
            continue;
        }
        if c == b'(' {
            depth += 1;
        } else if c == b')' {
            depth -= 1;
            if depth == 0 {
                return i + 1;
            }
        }
        i += 1;
    }
    b.len()
}

/// Whether any `contextBridge.exposeInMainWorld(...)` call exposes raw
/// `ipcRenderer` (the object or a bare method reference). Only each call's
/// balanced-paren argument region is scanned, with string contents stripped.
/// Pass comment-stripped code.
pub fn exposes_raw_ipc_renderer(code: &str) -> bool {
    let call_re = js::re(r"contextBridge\s*\.\s*exposeInMainWorld\s*\(", "");
    let raw_re = js::re(
        r"\bipcRenderer(?:\.(?:send|invoke|on|once|sendSync|postMessage|sendTo|sendToHost|removeListener|removeAllListeners))?\s*(?:[,}]|$)",
        "",
    );
    let mut last = 0;
    while last <= code.len() {
        let Some(m) = call_re.find_at(code, last) else {
            break;
        };
        let open = m.end() - 1;
        let end = matching_paren(code.as_bytes(), open);
        let args = strip_comments_and_strings(&code[open..end]);
        if raw_re.is_match(&args) {
            return true;
        }
        last = end;
    }
    false
}

//! Small helpers that reproduce the JavaScript semantics the TypeScript tools
//! rely on (regex syntax, `JSON.stringify`, number formatting, `parseInt`,
//! `trim`), so the Rust output matches the Node output byte for byte.

use regex::Regex;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

/// JavaScript `\s` (WhiteSpace + LineTerminator), which differs from Rust's
/// Unicode `\s` (Rust adds U+0085 and leaves out U+FEFF).
const JS_SPACE: &str = r"[\t\n\x0B\x0C\r \xA0\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}]";
const JS_NOT_SPACE: &str = r"[^\t\n\x0B\x0C\r \xA0\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}]";

/// Translate a JavaScript (non-unicode) regex source into `regex` crate
/// syntax. Look-around is not supported by the `regex` crate; callers that
/// need it implement the check by hand.
pub fn translate(src: &str) -> String {
    let chars: Vec<char> = src.chars().collect();
    let mut out = String::with_capacity(src.len() * 2);
    let mut in_class = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && i + 1 < chars.len() {
            let e = chars[i + 1];
            i += 2;
            match e {
                'd' => out.push_str("[0-9]"),
                'D' => out.push_str("[^0-9]"),
                'w' => out.push_str("[0-9A-Za-z_]"),
                'W' => out.push_str("[^0-9A-Za-z_]"),
                's' => out.push_str(JS_SPACE),
                'S' => out.push_str(JS_NOT_SPACE),
                'b' if in_class => out.push_str(r"\x08"),
                'b' => out.push_str(r"(?-u:\b)"),
                'B' => out.push_str(r"(?-u:\B)"),
                'u' if i + 4 <= chars.len() => {
                    let hex: String = chars[i..i + 4].iter().collect();
                    out.push_str(&format!(r"\x{{{hex}}}"));
                    i += 4;
                }
                _ if e.is_ascii_alphanumeric() => {
                    out.push('\\');
                    out.push(e);
                }
                _ => out.push_str(&regex::escape(&e.to_string())),
            }
            continue;
        }
        if in_class {
            match c {
                ']' => {
                    in_class = false;
                    out.push(']');
                }
                '[' | '&' | '~' => {
                    out.push('\\');
                    out.push(c);
                }
                _ => out.push(c),
            }
        } else {
            match c {
                '[' => {
                    in_class = true;
                    out.push('[');
                    if chars.get(i + 1) == Some(&'^') {
                        out.push('^');
                        i += 1;
                    }
                }
                '.' => out.push_str(r"[^\n\r\x{2028}\x{2029}]"),
                '(' if chars.get(i + 1) == Some(&'?')
                    && matches!(chars.get(i + 2), Some('=') | Some('!') | Some('<')) =>
                {
                    panic!("look-around is not supported: {src}")
                }
                _ => out.push(c),
            }
        }
        i += 1;
    }
    out
}

/// Compile a JavaScript regex (source plus flags `i` / `m`).
pub fn compile(src: &str, flags: &str) -> Regex {
    let mut prefix = String::new();
    if flags.contains('i') {
        prefix.push('i');
    }
    if flags.contains('m') {
        prefix.push_str("mR");
    }
    let body = translate(src);
    let full = if prefix.is_empty() {
        body
    } else {
        format!("(?{prefix}){body}")
    };
    Regex::new(&full).unwrap_or_else(|e| panic!("bad regex {src}: {e}"))
}

type Cache = HashMap<(&'static str, &'static str), Regex>;
static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// Cached [`compile`] for literal patterns.
pub fn re(src: &'static str, flags: &'static str) -> Regex {
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache
        .entry((src, flags))
        .or_insert_with(|| compile(src, flags))
        .clone()
}

/// `/src/flags.test(s)`
pub fn test(src: &'static str, flags: &'static str, s: &str) -> bool {
    re(src, flags).is_match(s)
}

pub fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

/// `String.prototype.trim`
pub fn trim(s: &str) -> &str {
    s.trim_matches(is_js_space)
}

/// `JSON.stringify(string)`: serde_json escapes exactly the same characters.
pub fn json_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_default()
}

/// `Number.parseInt(s, 10)`; `None` for NaN.
pub fn parse_int(s: &str) -> Option<f64> {
    let t = s.trim_start_matches(is_js_space);
    let (neg, rest) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let digits = &rest[..rest.bytes().take_while(u8::is_ascii_digit).count()];
    if digits.is_empty() {
        return None;
    }
    let v: f64 = digits.parse().ok()?;
    Some(if neg { -v } else { v })
}

/// `String(number)` for a JavaScript number.
pub fn num(v: f64) -> String {
    if v.is_nan() {
        return "NaN".into();
    }
    if v == 0.0 {
        return "0".into();
    }
    if v.is_infinite() {
        return if v > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    let sign = if v < 0.0 { "-" } else { "" };
    let e = format!("{:e}", v.abs());
    let (mant, exp) = e.split_once('e').unwrap_or((&e, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let digits: String = mant.chars().filter(|c| *c != '.').collect();
    let k = digits.len() as i32;
    let n = exp + 1;
    let body = if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        format!("{}.{}", &digits[..n as usize], &digits[n as usize..])
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let rest = if k > 1 {
            format!(".{}", &digits[1..])
        } else {
            String::new()
        };
        let d = n - 1;
        let s = if d >= 0 { "+" } else { "-" };
        format!("{}{rest}e{s}{}", &digits[..1], d.abs())
    };
    format!("{sign}{body}")
}

/// JavaScript truthiness of a JSON value.
pub fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

/// `s.charAt(0).toUpperCase() + s.slice(1)`
pub fn cap(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// Replace every run of `\r` / `\n` with one space: `s.replace(/[\r\n]+/g, " ")`.
pub fn one_line(s: &str) -> String {
    re(r"[\r\n]+", "").replace_all(s, " ").into_owned()
}

/// Typed accessors over a tool's argument object.
#[derive(Clone, Copy)]
pub struct Args<'a>(pub &'a serde_json::Map<String, Value>);

impl<'a> Args<'a> {
    pub fn get(&self, k: &str) -> Option<&'a Value> {
        self.0.get(k)
    }
    pub fn str(&self, k: &str) -> Option<&'a str> {
        self.0.get(k).and_then(Value::as_str)
    }
    /// `input.k || fallback`: a missing or empty string gives the fallback.
    pub fn str_or(&self, k: &str, fallback: &'a str) -> &'a str {
        self.str(k).filter(|s| !s.is_empty()).unwrap_or(fallback)
    }
    pub fn bool(&self, k: &str) -> Option<bool> {
        self.0.get(k).and_then(Value::as_bool)
    }
    pub fn num(&self, k: &str) -> Option<f64> {
        self.0.get(k).and_then(Value::as_f64)
    }
    pub fn arr(&self, k: &str) -> Option<&'a Vec<Value>> {
        self.0.get(k).and_then(Value::as_array)
    }
    pub fn obj(&self, k: &str) -> Option<Args<'a>> {
        self.0.get(k).and_then(Value::as_object).map(Args)
    }
}

/// Validate `value` against the subset of JSON Schema the tool schemas use
/// (type, properties, required, enum, anyOf, maxLength, pattern, minimum, exclusiveMinimum, maximum,
/// items, maxItems). Unknown properties are ignored, as zod strips them.
/// Returns a zod-style message for the first failure.
pub fn validate(schema: &Value, value: Option<&Value>, path: &str) -> Result<(), String> {
    let at = |msg: String| {
        if path.is_empty() {
            msg
        } else {
            format!("{msg} at {path}")
        }
    };
    if let Some(options) = schema.get("enum").and_then(Value::as_array) {
        if !value.is_some_and(|v| options.contains(v)) {
            let list: Vec<String> = options.iter().map(Value::to_string).collect();
            return Err(at(format!(
                "Invalid option: expected one of {}",
                list.join("|")
            )));
        }
        return Ok(());
    }
    if let Some(options) = schema.get("anyOf").and_then(Value::as_array) {
        // zod reports a failed union as one "Invalid input".
        if options.iter().any(|o| validate(o, value, path).is_ok()) {
            return Ok(());
        }
        return Err(at("Invalid input".into()));
    }
    let ty = schema.get("type").and_then(Value::as_str).unwrap_or("");
    let received = match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    };
    let expected = if ty == "integer" { "number" } else { ty };
    if !ty.is_empty() && received != expected {
        let want = if ty == "integer" { "int" } else { ty };
        return Err(at(format!(
            "Invalid input: expected {want}, received {received}"
        )));
    }
    let Some(value) = value else { return Ok(()) };
    match value {
        Value::String(s) => {
            let len = s.encode_utf16().count() as u64;
            if let Some(max) = schema.get("maxLength").and_then(Value::as_u64)
                && len > max
            {
                return Err(at(format!(
                    "Too big: expected string to have <={max} characters"
                )));
            }
            if let Some(p) = schema.get("pattern").and_then(Value::as_str)
                && !compile(p, "").is_match(s)
            {
                return Err(at(format!("Invalid string: must match pattern /{p}/")));
            }
        }
        Value::Number(n) => {
            let f = n.as_f64().unwrap_or(f64::NAN);
            if ty == "integer" && (f.fract() != 0.0 || f.abs() > 9_007_199_254_740_991.0) {
                return Err(at("Invalid input: expected int, received number".into()));
            }
            if let Some(min) = schema.get("minimum").and_then(Value::as_f64)
                && f < min
            {
                return Err(at(format!(
                    "Too small: expected number to be >={}",
                    num(min)
                )));
            }
            if let Some(min) = schema.get("exclusiveMinimum").and_then(Value::as_f64)
                && f <= min
            {
                return Err(at(format!(
                    "Too small: expected number to be >{}",
                    num(min)
                )));
            }
            if let Some(max) = schema.get("maximum").and_then(Value::as_f64)
                && f > max
            {
                return Err(at(format!("Too big: expected number to be <={}", num(max))));
            }
        }
        Value::Array(items) => {
            if let Some(max) = schema.get("maxItems").and_then(Value::as_u64)
                && items.len() as u64 > max
            {
                return Err(at(format!("Too big: expected array to have <={max} items")));
            }
            if let Some(item_schema) = schema.get("items") {
                for (i, item) in items.iter().enumerate() {
                    let p = if path.is_empty() {
                        i.to_string()
                    } else {
                        format!("{path}.{i}")
                    };
                    validate(item_schema, Some(item), &p)?;
                }
            }
        }
        Value::Object(map) => {
            let required: Vec<&str> = schema
                .get("required")
                .and_then(Value::as_array)
                .map(|r| r.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            if let Some(props) = schema.get("properties").and_then(Value::as_object) {
                for (k, sub) in props {
                    let p = if path.is_empty() {
                        k.clone()
                    } else {
                        format!("{path}.{k}")
                    };
                    match map.get(k) {
                        Some(v) => validate(sub, Some(v), &p)?,
                        None if required.contains(&k.as_str()) => validate(sub, None, &p)?,
                        None => {}
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_formatting_matches_javascript() {
        for (v, s) in [
            (800.0, "800"),
            (800.5, "800.5"),
            (0.1, "0.1"),
            (1e-7, "1e-7"),
            (0.000001, "0.000001"),
            (1e21, "1e+21"),
            (1.5e22, "1.5e+22"),
            (123456789012345680000.0, "123456789012345680000"),
            (-3.0, "-3"),
            (-0.0, "0"),
        ] {
            assert_eq!(num(v), s, "{v}");
        }
    }

    #[test]
    fn parse_int_matches_javascript() {
        assert_eq!(parse_int("45"), Some(45.0));
        assert_eq!(parse_int("  45abc"), Some(45.0));
        assert_eq!(parse_int("-3"), Some(-3.0));
        assert_eq!(parse_int("+7"), Some(7.0));
        assert_eq!(parse_int("abc"), None);
        assert_eq!(parse_int("v45"), None);
        assert_eq!(parse_int(""), None);
    }

    #[test]
    fn translated_regexes_compile_and_behave() {
        let scheme = compile(r"^[a-zA-Z][a-zA-Z0-9+.-]*(?::\/\/.*)?$", "");
        assert!(scheme.is_match("myapp://x"));
        let token = compile("^[^\\s;'\"]+$", "");
        assert!(token.is_match("https://a.b"));
        assert!(!token.is_match("a b"));
        let url = compile("^[^\"`\\\\$\\n\\r\\u2028\\u2029]*$", "");
        assert!(url.is_match("/a.html"));
        assert!(!url.is_match("a\u{2028}"));
        assert!(compile(r"\bipcRenderer\b", "").is_match("(ipcRenderer)"));
        assert!(!compile(r"a.b", "").is_match("a\rb"));
        assert!(compile(r"^Squirrel:", "im").is_match("x\nsquirrel: up"));
        assert!(compile(r"^[a-zA-Z_$][\w$]*$", "").is_match("$api_1"));
    }
}

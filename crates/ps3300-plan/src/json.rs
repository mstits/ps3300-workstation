//! JSON as Python's `json` module reads and writes it.
//!
//! The measurement tables must be read to the last bit, and the manifest must come out as
//! `json.dumps(manifest, indent=1)` writes it: whole numbers apart from fractions, a fraction in
//! its shortest form that reads back the same, a table's entries in the order they were put in.

use std::fmt::{self, Write as _};
use std::ops::Index;

/// One JSON value. A table keeps the order of its entries.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    List(Vec<Value>),
    Table(Vec<(String, Value)>),
}

/// Where a text stopped being JSON.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub at: usize,
    pub what: &'static str,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at byte {}", self.what, self.at)
    }
}

impl std::error::Error for Error {}

static NULL: Value = Value::Null;

impl Value {
    /// A number, whole or not.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Int(whole) => Some(*whole as f64),
            Value::Float(number) => Some(*number),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::Int(whole) => Some(*whole),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(flag) => Some(*flag),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Text(text) => Some(text),
            _ => None,
        }
    }

    pub fn as_list(&self) -> Option<&[Value]> {
        match self {
            Value::List(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_table(&self) -> Option<&[(String, Value)]> {
        match self {
            Value::Table(entries) => Some(entries),
            _ => None,
        }
    }

    /// An entry of a table, if this is a table that has it.
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.as_table()?.iter().find(|(name, _)| name == key).map(|(_, value)| value)
    }

    /// A list of numbers.
    pub fn as_numbers(&self) -> Option<Vec<f64>> {
        self.as_list()?.iter().map(Value::as_f64).collect()
    }

    /// The text `json.dumps(value, indent=1)` gives.
    pub fn dumps_indented(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, Some(0));
        out
    }

    /// The text `json.dumps(value)` gives.
    pub fn dumps(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, None);
        out
    }

    /// The text `json.dumps(value, separators=(",", ":"), ensure_ascii=False, allow_nan=False)`
    /// gives: no space between the parts and every letter as it is. None where a number in it is
    /// nan or infinite, which JSON has no form for.
    pub fn dumps_compact(&self) -> Option<String> {
        let mut out = String::new();
        self.write_compact(&mut out)?;
        Some(out)
    }

    fn write_compact(&self, out: &mut String) -> Option<()> {
        match self {
            Value::Float(number) if !number.is_finite() => return None,
            Value::Text(text) => write_text(out, text, false),
            Value::List(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    item.write_compact(out)?;
                }
                out.push(']');
            }
            Value::Table(entries) => {
                out.push('{');
                for (i, (key, value)) in entries.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_text(out, key, false);
                    out.push(':');
                    value.write_compact(out)?;
                }
                out.push('}');
            }
            Value::Null | Value::Bool(_) | Value::Int(_) | Value::Float(_) => self.write(out, None),
        }
        Some(())
    }

    fn write(&self, out: &mut String, level: Option<usize>) {
        let line = |out: &mut String, level: usize| {
            out.push('\n');
            out.extend(std::iter::repeat_n(' ', level));
        };
        match self {
            Value::Null => out.push_str("null"),
            Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
            Value::Int(whole) => {
                let _ = write!(out, "{whole}");
            }
            Value::Float(number) => out.push_str(&float_repr(*number)),
            Value::Text(text) => write_text(out, text, true),
            Value::List(items) => {
                if items.is_empty() {
                    out.push_str("[]");
                    return;
                }
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(if level.is_some() { "," } else { ", " });
                    }
                    if let Some(level) = level {
                        line(out, level + 1);
                    }
                    item.write(out, level.map(|level| level + 1));
                }
                if let Some(level) = level {
                    line(out, level);
                }
                out.push(']');
            }
            Value::Table(entries) => {
                if entries.is_empty() {
                    out.push_str("{}");
                    return;
                }
                out.push('{');
                for (i, (key, value)) in entries.iter().enumerate() {
                    if i > 0 {
                        out.push_str(if level.is_some() { "," } else { ", " });
                    }
                    if let Some(level) = level {
                        line(out, level + 1);
                    }
                    write_text(out, key, true);
                    out.push_str(": ");
                    value.write(out, level.map(|level| level + 1));
                }
                if let Some(level) = level {
                    line(out, level);
                }
                out.push('}');
            }
        }
    }
}

impl Index<&str> for Value {
    type Output = Value;

    /// An entry of a table, or null where there is none.
    fn index(&self, key: &str) -> &Value {
        self.get(key).unwrap_or(&NULL)
    }
}

impl Index<usize> for Value {
    type Output = Value;

    /// An item of a list, or null where there is none.
    fn index(&self, at: usize) -> &Value {
        self.as_list().and_then(|items| items.get(at)).unwrap_or(&NULL)
    }
}

/// A number as Python's `repr` writes it: the shortest digits that read back the same, with a
/// fraction or an exponent always shown.
pub fn float_repr(number: f64) -> String {
    if number.is_nan() {
        return "NaN".to_string();
    }
    if number.is_infinite() {
        return if number > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    let text = format!("{number:?}");
    // Rust and Python turn to an exponent at the same sizes and differ only in how they write it.
    match text.split_once('e') {
        None => text,
        Some((digits, exponent)) => {
            let (sign, size) = match exponent.strip_prefix('-') {
                Some(size) => ('-', size),
                None => ('+', exponent),
            };
            format!("{digits}e{sign}{size:0>2}")
        }
    }
}

/// `ascii`: Python's `ensure_ascii`, which writes everything past `~` as `\u` escapes. Without it
/// only the control characters under a space are.
fn write_text(out: &mut String, text: &str, ascii: bool) {
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ' '..='~' => out.push(character),
            other if !ascii && other > ' ' => out.push(other),
            other => {
                let mut units = [0u16; 2];
                for unit in other.encode_utf16(&mut units) {
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
        }
    }
    out.push('"');
}

/// Read one JSON text.
pub fn parse(text: &str) -> Result<Value, Error> {
    let mut reader = Reader { bytes: text.as_bytes(), at: 0 };
    let value = reader.value()?;
    reader.skip_space();
    if reader.at != reader.bytes.len() {
        return Err(reader.error("more text after the value"));
    }
    Ok(value)
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn error(&self, what: &'static str) -> Error {
        Error { at: self.at, what }
    }

    fn skip_space(&mut self) {
        while matches!(self.bytes.get(self.at), Some(b' ' | b'\n' | b'\r' | b'\t')) {
            self.at += 1;
        }
    }

    fn word(&mut self, word: &str) -> bool {
        let found = self.bytes[self.at..].starts_with(word.as_bytes());
        if found {
            self.at += word.len();
        }
        found
    }

    fn value(&mut self) -> Result<Value, Error> {
        self.skip_space();
        match self.bytes.get(self.at) {
            None => Err(self.error("the text ends where a value should be")),
            Some(b'{') => {
                self.at += 1;
                let mut entries = Vec::new();
                self.skip_space();
                if self.bytes.get(self.at) == Some(&b'}') {
                    self.at += 1;
                    return Ok(Value::Table(entries));
                }
                loop {
                    self.skip_space();
                    if self.bytes.get(self.at) != Some(&b'"') {
                        return Err(self.error("a table's key is not text"));
                    }
                    let key = self.text()?;
                    self.skip_space();
                    if self.bytes.get(self.at) != Some(&b':') {
                        return Err(self.error("no colon after a table's key"));
                    }
                    self.at += 1;
                    entries.push((key, self.value()?));
                    self.skip_space();
                    match self.bytes.get(self.at) {
                        Some(b',') => self.at += 1,
                        Some(b'}') => {
                            self.at += 1;
                            return Ok(Value::Table(entries));
                        }
                        _ => return Err(self.error("a table is not closed")),
                    }
                }
            }
            Some(b'[') => {
                self.at += 1;
                let mut items = Vec::new();
                self.skip_space();
                if self.bytes.get(self.at) == Some(&b']') {
                    self.at += 1;
                    return Ok(Value::List(items));
                }
                loop {
                    items.push(self.value()?);
                    self.skip_space();
                    match self.bytes.get(self.at) {
                        Some(b',') => self.at += 1,
                        Some(b']') => {
                            self.at += 1;
                            return Ok(Value::List(items));
                        }
                        _ => return Err(self.error("a list is not closed")),
                    }
                }
            }
            Some(b'"') => Ok(Value::Text(self.text()?)),
            Some(_) => {
                if self.word("null") {
                    return Ok(Value::Null);
                }
                if self.word("true") {
                    return Ok(Value::Bool(true));
                }
                if self.word("false") {
                    return Ok(Value::Bool(false));
                }
                // Python writes these three for numbers JSON has no form for.
                if self.word("NaN") {
                    return Ok(Value::Float(f64::NAN));
                }
                if self.word("Infinity") {
                    return Ok(Value::Float(f64::INFINITY));
                }
                if self.word("-Infinity") {
                    return Ok(Value::Float(f64::NEG_INFINITY));
                }
                self.number()
            }
        }
    }

    fn number(&mut self) -> Result<Value, Error> {
        let from = self.at;
        while matches!(self.bytes.get(self.at), Some(b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E')) {
            self.at += 1;
        }
        let token = std::str::from_utf8(&self.bytes[from..self.at]).unwrap_or("");
        let whole = !token.contains(['.', 'e', 'E']);
        if whole && let Ok(value) = token.parse::<i64>() {
            return Ok(Value::Int(value));
        }
        match token.parse::<f64>() {
            Ok(value) if !token.is_empty() => Ok(Value::Float(value)),
            _ => {
                self.at = from;
                Err(self.error("not a value"))
            }
        }
    }

    fn hex4(&mut self) -> Result<u32, Error> {
        let digits = self.bytes.get(self.at..self.at + 4).ok_or(self.error("a short \\u escape"))?;
        let digits = std::str::from_utf8(digits).map_err(|_| self.error("a bad \\u escape"))?;
        let unit = u32::from_str_radix(digits, 16).map_err(|_| self.error("a bad \\u escape"))?;
        self.at += 4;
        Ok(unit)
    }

    fn text(&mut self) -> Result<String, Error> {
        self.at += 1;
        let mut out = Vec::new();
        loop {
            let byte = *self.bytes.get(self.at).ok_or(self.error("text is not closed"))?;
            self.at += 1;
            match byte {
                b'"' => break,
                b'\\' => {
                    let escape = *self.bytes.get(self.at).ok_or(self.error("text is not closed"))?;
                    self.at += 1;
                    let character = match escape {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            let mut unit = self.hex4()?;
                            if (0xd800..0xdc00).contains(&unit) && self.word("\\u") {
                                let low = self.hex4()?;
                                unit = 0x10000 + ((unit - 0xd800) << 10) + (low.wrapping_sub(0xdc00) & 0x3ff);
                            }
                            char::from_u32(unit).unwrap_or('\u{fffd}')
                        }
                        _ => return Err(self.error("an escape JSON does not have")),
                    };
                    out.extend(character.encode_utf8(&mut [0; 4]).as_bytes());
                }
                other => out.push(other),
            }
        }
        String::from_utf8(out).map_err(|_| self.error("text is not UTF-8"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_numbers_to_the_last_bit() {
        // left-bank.json's first poly coefficient, which a fast reader gets one unit off.
        let value = parse("[1.8132392391149506, -3.904697533428863, 2, -7, 1e-05, 2.5E3]").unwrap();
        let numbers = value.as_numbers().unwrap();
        assert_eq!(numbers, vec![1.8132392391149506, -3.904697533428863, 2.0, -7.0, 1e-5, 2500.0]);
        assert_eq!(value[2], Value::Int(2));
        assert_eq!(value[4], Value::Float(1e-5));
    }

    #[test]
    fn reads_tables_lists_text_and_words() {
        let value = parse(r#" {"a": [1, 2.5, null, true, false], "b": {"c": "x\n\u00e9\ud83d\ude00\"/"}, "d": NaN} "#)
            .unwrap();
        assert_eq!(value["a"][1].as_f64(), Some(2.5));
        assert_eq!(value["a"][2], Value::Null);
        assert_eq!(value["a"][3].as_bool(), Some(true));
        assert_eq!(value["b"]["c"].as_str(), Some("x\n\u{e9}\u{1f600}\"/"));
        assert!(value["d"].as_f64().unwrap().is_nan());
        assert_eq!(value["missing"]["deeper"], Value::Null);
        let keys: Vec<&str> = value.as_table().unwrap().iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(keys, ["a", "b", "d"]);
    }

    #[test]
    fn refuses_what_is_not_json() {
        assert_eq!(parse("[1, 2").unwrap_err().what, "a list is not closed");
        assert_eq!(parse("{\"a\" 1}").unwrap_err().what, "no colon after a table's key");
        assert_eq!(parse("[1] x").unwrap_err().what, "more text after the value");
        assert_eq!(parse("hello").unwrap_err().what, "not a value");
        assert_eq!(parse("").unwrap_err().what, "the text ends where a value should be");
    }

    #[test]
    fn writes_numbers_as_python_does() {
        // Each pair read from Python 3.14's repr on 2026-12-30.
        for (number, text) in [
            (1.0, "1.0"),
            (0.1, "0.1"),
            (-2.5, "-2.5"),
            (1e-5, "1e-05"),
            (1.5e-7, "1.5e-07"),
            (0.0001, "0.0001"),
            (1e16, "1e+16"),
            (1.2345e22, "1.2345e+22"),
            (123456789012345.0, "123456789012345.0"),
            (1e-300, "1e-300"),
            (0.6000000000000001, "0.6000000000000001"),
        ] {
            assert_eq!(float_repr(number), text);
        }
        assert_eq!(float_repr(f64::NAN), "NaN");
        assert_eq!(float_repr(f64::NEG_INFINITY), "-Infinity");
    }

    #[test]
    fn writes_what_json_dumps_writes() {
        let value = Value::Table(vec![
            ("clips".to_string(), Value::List(vec![Value::Table(vec![
                ("name".to_string(), Value::Text("a\u{e9}\"".to_string())),
                ("at_s".to_string(), Value::Float(0.6)),
                ("key".to_string(), Value::Int(57)),
            ])])),
            ("empty".to_string(), Value::List(Vec::new())),
            ("none".to_string(), Value::Null),
        ]);
        // json.dumps(value, indent=1) in Python 3.14.
        let want = "{\n \"clips\": [\n  {\n   \"name\": \"a\\u00e9\\\"\",\n   \"at_s\": 0.6,\n   \"key\": 57\n  }\n ],\n \"empty\": [],\n \"none\": null\n}";
        assert_eq!(value.dumps_indented(), want);
        assert_eq!(value.dumps(), "{\"clips\": [{\"name\": \"a\\u00e9\\\"\", \"at_s\": 0.6, \"key\": 57}], \"empty\": [], \"none\": null}");
        assert_eq!(parse(&value.dumps_indented()).unwrap(), value);
    }

    #[test]
    fn writes_what_json_dumps_writes_without_spaces_or_ascii_escapes() {
        let list = |items: Vec<Value>| Value::List(items);
        let value = Value::Table(vec![
            ("says".to_string(), Value::Text("Caf\u{e9} \"x\"\\ \u{7f}\u{1f600}\u{1}\n\t\u{8}\u{c}\r/".to_string())),
            (
                "n".to_string(),
                list(vec![
                    Value::Int(1),
                    Value::Float(-2.5),
                    Value::Null,
                    Value::Bool(true),
                    Value::Bool(false),
                    Value::Float(1e-5),
                    Value::Float(-0.0),
                ]),
            ),
            ("e".to_string(), list(Vec::new())),
            ("t".to_string(), Value::Table(Vec::new())),
            (
                "k\u{e9}y".to_string(),
                Value::Table(vec![("a".to_string(), list(vec![list(vec![Value::Int(1), Value::Int(2)]), list(vec![Value::Int(3)])]))]),
            ),
        ]);
        // json.dumps(value, separators=(",", ":"), ensure_ascii=False, allow_nan=False) in Python
        // 3.14, read on 2026-12-30.
        let want = "{\"says\":\"Caf\u{e9} \\\"x\\\"\\\\ \u{7f}\u{1f600}\\u0001\\n\\t\\b\\f\\r/\",\"n\":[1,-2.5,null,true,false,1e-05,-0.0],\"e\":[],\"t\":{},\"k\u{e9}y\":{\"a\":[[1,2],[3]]}}";
        assert_eq!(value.dumps_compact().as_deref(), Some(want));
        assert_eq!(parse(want).unwrap(), value);
        // With allow_nan=False Python refuses these three, however deep they sit.
        for number in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let deep = list(vec![Value::Int(1), Value::Table(vec![("a".to_string(), Value::Float(number))])]);
            assert_eq!(deep.dumps_compact(), None);
        }
    }
}

use std::fmt::Write;

#[derive(Debug, Clone, PartialEq)]
pub enum MiRecord {
    Result {
        token: Option<u64>,
        class: String,
        results: Vec<(String, MiValue)>,
    },
    ExecAsync {
        token: Option<u64>,
        class: String,
        results: Vec<(String, MiValue)>,
    },
    StatusAsync {
        token: Option<u64>,
        class: String,
        results: Vec<(String, MiValue)>,
    },
    NotifyAsync {
        token: Option<u64>,
        class: String,
        results: Vec<(String, MiValue)>,
    },
    ConsoleStream(String),
    TargetStream(String),
    LogStream(String),
    Prompt,
    Other(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum MiValue {
    Const(String),
    Tuple(Vec<(String, MiValue)>),
    List(Vec<MiValue>),
}

impl MiValue {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            MiValue::Const(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_list(&self) -> Option<&[MiValue]> {
        match self {
            MiValue::List(items) => Some(items.as_slice()),
            _ => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&MiValue> {
        match self {
            MiValue::Tuple(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(|v| v.as_str())
    }
}

pub fn find_field<'a>(fields: &'a [(String, MiValue)], key: &str) -> Option<&'a MiValue> {
    fields.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

pub fn find_str<'a>(fields: &'a [(String, MiValue)], key: &str) -> Option<&'a str> {
    find_field(fields, key).and_then(|v| v.as_str())
}

/// Escape an argument string for GDB/MI double-quoted syntax.
pub fn mi_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn parse_mi_line(line: &str) -> MiRecord {
    let trimmed = line.trim_end_matches(|c| c == '\r' || c == '\n');
    if trimmed == "(gdb)" || trimmed == "(gdb) " {
        return MiRecord::Prompt;
    }

    let bytes = trimmed.as_bytes();
    let mut pos = 0;

    // Optional numeric token prefix
    let token_start = pos;
    while pos < bytes.len() && bytes[pos].is_ascii_digit() {
        pos += 1;
    }
    let token = if pos > token_start {
        trimmed[token_start..pos].parse::<u64>().ok()
    } else {
        None
    };

    if pos >= bytes.len() {
        return MiRecord::Other(trimmed.to_string());
    }

    let prefix = bytes[pos];
    pos += 1;

    match prefix {
        b'~' => MiRecord::ConsoleStream(parse_c_string_rest(&trimmed[pos..])),
        b'@' => MiRecord::TargetStream(parse_c_string_rest(&trimmed[pos..])),
        b'&' => MiRecord::LogStream(parse_c_string_rest(&trimmed[pos..])),
        b'^' | b'*' | b'+' | b'=' => {
            let mut p = MiParser {
                bytes,
                pos,
            };
            let class = p.parse_ident();
            let mut results = Vec::new();
            while p.peek() == Some(b',') {
                p.pos += 1;
                if let Some((k, v)) = p.parse_result() {
                    results.push((k, v));
                } else {
                    break;
                }
            }
            match prefix {
                b'^' => MiRecord::Result {
                    token,
                    class,
                    results,
                },
                b'*' => MiRecord::ExecAsync {
                    token,
                    class,
                    results,
                },
                b'+' => MiRecord::StatusAsync {
                    token,
                    class,
                    results,
                },
                b'=' => MiRecord::NotifyAsync {
                    token,
                    class,
                    results,
                },
                _ => unreachable!(),
            }
        }
        _ => MiRecord::Other(trimmed.to_string()),
    }
}

fn parse_c_string_rest(s: &str) -> String {
    let mut p = MiParser {
        bytes: s.as_bytes(),
        pos: 0,
    };
    p.parse_c_string().unwrap_or_else(|| s.to_string())
}

struct MiParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> MiParser<'a> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_ident(&mut self) -> String {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' {
                self.pos += 1;
            } else {
                break;
            }
        }
        String::from_utf8_lossy(&self.bytes[start..self.pos]).into_owned()
    }

    fn parse_result(&mut self) -> Option<(String, MiValue)> {
        let name = self.parse_ident();
        if name.is_empty() || self.peek() != Some(b'=') {
            return None;
        }
        self.pos += 1; // '='
        let val = self.parse_value()?;
        Some((name, val))
    }

    fn parse_value(&mut self) -> Option<MiValue> {
        match self.peek()? {
            b'"' => self.parse_c_string().map(MiValue::Const),
            b'{' => self.parse_tuple(),
            b'[' => self.parse_list(),
            _ => None,
        }
    }

    fn parse_tuple(&mut self) -> Option<MiValue> {
        self.pos += 1; // '{'
        let mut entries = Vec::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Some(MiValue::Tuple(entries));
        }
        loop {
            if let Some((k, v)) = self.parse_result() {
                entries.push((k, v));
            } else {
                // Skip until '}' or ',' on malformed input
                while let Some(b) = self.peek() {
                    if b == b',' || b == b'}' {
                        break;
                    }
                    self.pos += 1;
                }
            }
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Some(MiValue::Tuple(entries));
                }
                _ => return Some(MiValue::Tuple(entries)),
            }
        }
    }

    fn parse_list(&mut self) -> Option<MiValue> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Some(MiValue::List(items));
        }
        loop {
            match self.peek() {
                Some(b'"') | Some(b'{') | Some(b'[') => {
                    if let Some(v) = self.parse_value() {
                        items.push(v);
                    }
                }
                Some(_) => {
                    // MI lists often contain named results like [frame={...},frame={...}]
                    if let Some((k, v)) = self.parse_result() {
                        items.push(MiValue::Tuple(vec![(k, v)]));
                    } else {
                        break;
                    }
                }
                None => break,
            }
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Some(MiValue::List(items));
                }
                _ => return Some(MiValue::List(items)),
            }
        }
        Some(MiValue::List(items))
    }

    fn parse_c_string(&mut self) -> Option<String> {
        if self.peek() != Some(b'"') {
            return None;
        }
        self.pos += 1;
        let mut raw_bytes = Vec::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Some(String::from_utf8_lossy(&raw_bytes).into_owned());
            }
            if b == b'\\' {
                self.pos += 1;
                if self.pos >= self.bytes.len() {
                    break;
                }
                let esc = self.bytes[self.pos];
                self.pos += 1;
                match esc {
                    b'n' => raw_bytes.push(b'\n'),
                    b'r' => raw_bytes.push(b'\r'),
                    b't' => raw_bytes.push(b'\t'),
                    b'"' => raw_bytes.push(b'"'),
                    b'\\' => raw_bytes.push(b'\\'),
                    b'0'..=b'7' => {
                        let mut val = (esc - b'0') as u8;
                        for _ in 0..2 {
                            if let Some(d @ b'0'..=b'7') = self.peek() {
                                val = val.wrapping_mul(8).wrapping_add(d - b'0');
                                self.pos += 1;
                            } else {
                                break;
                            }
                        }
                        raw_bytes.push(val);
                    }
                    b'x' => {
                        let mut val = 0u8;
                        for _ in 0..2 {
                            if let Some(h) = self.peek().and_then(hex_digit) {
                                val = val.wrapping_mul(16).wrapping_add(h);
                                self.pos += 1;
                            } else {
                                break;
                            }
                        }
                        raw_bytes.push(val);
                    }
                    other => raw_bytes.push(other),
                }
            } else {
                raw_bytes.push(b);
                self.pos += 1;
            }
        }
        Some(String::from_utf8_lossy(&raw_bytes).into_owned())
    }
}

fn hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Format a human-readable summary of GDB/MI error message if present.
pub fn mi_error_msg(results: &[(String, MiValue)]) -> String {
    if let Some(msg) = find_str(results, "msg") {
        msg.to_string()
    } else {
        let mut s = String::new();
        let _ = write!(s, "{:?}", results);
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_stopped_record() {
        let line = r#"*stopped,reason="breakpoint-hit",disp="keep",bkptno="1",frame={addr="0x5555",func="main::compute",args=[{name="x",value="10"}],file="/tmp/main.rs",fullname="/tmp/main.rs",line="17"},thread-id="1""#;
        match parse_mi_line(line) {
            MiRecord::ExecAsync {
                token,
                class,
                results,
            } => {
                assert_eq!(token, None);
                assert_eq!(class, "stopped");
                assert_eq!(find_str(&results, "reason"), Some("breakpoint-hit"));
                let frame = find_field(&results, "frame").unwrap();
                assert_eq!(frame.get_str("func"), Some("main::compute"));
                assert_eq!(frame.get_str("line"), Some("17"));
            }
            other => panic!("unexpected record: {:?}", other),
        }
    }

    #[test]
    fn parse_token_stack_frames() {
        let line = r#"42^done,stack=[frame={level="0",func="compute",line="8"},frame={level="1",func="main",line="17"}]"#;
        match parse_mi_line(line) {
            MiRecord::Result {
                token,
                class,
                results,
            } => {
                assert_eq!(token, Some(42));
                assert_eq!(class, "done");
                let stack = find_field(&results, "stack").unwrap().as_list().unwrap();
                assert_eq!(stack.len(), 2);
                let f0 = stack[0].get("frame").unwrap();
                assert_eq!(f0.get_str("func"), Some("compute"));
                assert_eq!(f0.get_str("line"), Some("8"));
            }
            other => panic!("unexpected record: {:?}", other),
        }
    }

    #[test]
    fn parse_var_children_with_rust_vec() {
        let line = r#"7^done,numchild="2",displayhint="array",children=[child={name="v.[0]",exp="[0]",numchild="0",value="10",type="i32"},child={name="v.[1]",exp="[1]",numchild="0",value="\"hi\"",type="&str"}],has_more="0""#;
        match parse_mi_line(line) {
            MiRecord::Result {
                token: Some(7),
                class,
                results,
            } => {
                assert_eq!(class, "done");
                let children = find_field(&results, "children").unwrap().as_list().unwrap();
                assert_eq!(children.len(), 2);
                let c1 = children[1].get("child").unwrap();
                assert_eq!(c1.get_str("value"), Some("\"hi\""));
            }
            other => panic!("unexpected: {:?}", other),
        }
    }
}

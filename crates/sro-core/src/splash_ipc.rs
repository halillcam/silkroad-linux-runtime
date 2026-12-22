use std::collections::BTreeMap;
use std::io::{self, Write};

use thiserror::Error;

pub const SPLASH_PROTOCOL_VERSION: u8 = 1;

/// Errors returned while decoding splash IPC JSON lines.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum SplashProtocolError {
    #[error("empty IPC message")]
    EmptyMessage,

    #[error("malformed JSON payload: {0}")]
    MalformedJson(String),

    #[error("missing required field: {0}")]
    MissingField(&'static str),

    #[error("invalid field value for '{field}': {reason}")]
    InvalidField {
        field: &'static str,
        reason: String,
    },

    #[error("unknown splash message type: {0}")]
    UnknownType(String),
}

/// Line-delimited JSON messages streamed from `sro-runtime` to `sro-splash` over `stdin`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SplashMessage {
    Init {
        title: String,
        subtitle: Option<String>,
        server: Option<String>,
    },
    Progress {
        stage: String,
        percent: Option<u8>,
        message: String,
        detail: Option<String>,
    },
    Error {
        message: String,
    },
    Done {
        message: Option<String>,
    },
}

impl SplashMessage {
    /// Serializes this message as a single compact JSON line without a trailing newline.
    pub fn to_json_line(&self) -> String {
        let mut out = String::with_capacity(128);
        out.push('{');
        match self {
            Self::Init {
                title,
                subtitle,
                server,
            } => {
                out.push_str("\"type\":\"init\",\"title\":");
                push_json_string(&mut out, title);
                if let Some(sub) = subtitle {
                    out.push_str(",\"subtitle\":");
                    push_json_string(&mut out, sub);
                }
                if let Some(srv) = server {
                    out.push_str(",\"server\":");
                    push_json_string(&mut out, srv);
                }
            }
            Self::Progress {
                stage,
                percent,
                message,
                detail,
            } => {
                out.push_str("\"type\":\"progress\",\"stage\":");
                push_json_string(&mut out, stage);
                out.push_str(",\"percent\":");
                match percent {
                    Some(pct) => {
                        let clamped = (*pct).min(100);
                        out.push_str(&clamped.to_string());
                    }
                    None => out.push_str("null"),
                }
                out.push_str(",\"message\":");
                push_json_string(&mut out, message);
                if let Some(det) = detail {
                    out.push_str(",\"detail\":");
                    push_json_string(&mut out, det);
                }
            }
            Self::Error { message } => {
                out.push_str("\"type\":\"error\",\"message\":");
                push_json_string(&mut out, message);
            }
            Self::Done { message } => {
                out.push_str("\"type\":\"done\"");
                if let Some(msg) = message {
                    out.push_str(",\"message\":");
                    push_json_string(&mut out, msg);
                }
            }
        }
        out.push('}');
        out
    }

    /// Parses a single JSON line into a `SplashMessage`.
    pub fn parse_json_line(line: &str) -> Result<Self, SplashProtocolError> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return Err(SplashProtocolError::EmptyMessage);
        }

        let mut cursor = JsonCursor::new(trimmed);
        cursor.skip_ws();
        if !cursor.consume_byte(b'{') {
            return Err(SplashProtocolError::MalformedJson(
                "expected '{'".to_string(),
            ));
        }

        let mut msg_type: Option<String> = None;
        let mut title: Option<String> = None;
        let mut subtitle: Option<String> = None;
        let mut server: Option<String> = None;
        let mut stage: Option<String> = None;
        let mut percent: Option<u8> = None;
        let mut message: Option<String> = None;
        let mut detail: Option<String> = None;

        loop {
            cursor.skip_ws();
            if cursor.consume_byte(b'}') {
                break;
            }
            let key = cursor.parse_string()?;
            cursor.skip_ws();
            if !cursor.consume_byte(b':') {
                return Err(SplashProtocolError::MalformedJson(
                    "expected ':' after key".to_string(),
                ));
            }
            cursor.skip_ws();

            match key.as_str() {
                "type" => msg_type = Some(cursor.parse_string()?),
                "title" => title = cursor.parse_optional_string()?,
                "subtitle" => subtitle = cursor.parse_optional_string()?,
                "server" => server = cursor.parse_optional_string()?,
                "stage" => stage = cursor.parse_optional_string()?,
                "message" => message = cursor.parse_optional_string()?,
                "detail" => detail = cursor.parse_optional_string()?,
                "percent" => {
                    percent = cursor.parse_optional_percent()?;
                }
                _ => cursor.skip_value()?,
            }

            cursor.skip_ws();
            if cursor.consume_byte(b',') {
                continue;
            }
            if cursor.consume_byte(b'}') {
                break;
            }
            return Err(SplashProtocolError::MalformedJson(
                "expected ',' or '}'".to_string(),
            ));
        }

        cursor.skip_ws();
        if cursor.peek().is_some() {
            return Err(SplashProtocolError::MalformedJson(
                "unexpected trailing data".to_string(),
            ));
        }

        let kind = msg_type.ok_or(SplashProtocolError::MissingField("type"))?;
        match kind.as_str() {
            "init" => Ok(Self::Init {
                title: title.ok_or(SplashProtocolError::MissingField("title"))?,
                subtitle,
                server,
            }),
            "progress" => Ok(Self::Progress {
                stage: stage.unwrap_or_else(|| "working".to_string()),
                percent,
                message: message.ok_or(SplashProtocolError::MissingField("message"))?,
                detail,
            }),
            "error" => Ok(Self::Error {
                message: message.ok_or(SplashProtocolError::MissingField("message"))?,
            }),
            "done" => Ok(Self::Done { message }),
            other => Err(SplashProtocolError::UnknownType(other.to_string())),
        }
    }
}

/// Writes a single JSON line and flushes immediately so the splash UI updates in real time.
pub fn write_splash_message<W: Write>(writer: &mut W, msg: &SplashMessage) -> io::Result<()> {
    writer.write_all(msg.to_json_line().as_bytes())?;
    writer.write_all(b"\n")?;
    writer.flush()
}

/// Returns `true` if a graphical display server (`DISPLAY` or `WAYLAND_DISPLAY`) is present.
pub fn has_display_server(env: &BTreeMap<String, String>) -> bool {
    let has_x11 = env.get("DISPLAY").is_some_and(|v| !v.trim().is_empty());
    let has_wayland = env
        .get("WAYLAND_DISPLAY")
        .is_some_and(|v| !v.trim().is_empty());
    has_x11 || has_wayland
}

/// Returns `true` if `sro-splash` should be launched for the current invocation.
pub fn should_enable_splash(env: &BTreeMap<String, String>, no_splash: bool) -> bool {
    !no_splash && has_display_server(env)
}

fn push_json_string(out: &mut String, value: &str) {
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

struct JsonCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonCursor<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn consume_byte(&mut self, expected: u8) -> bool {
        if self.peek() == Some(expected) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn consume_literal(&mut self, literal: &[u8]) -> bool {
        if self.bytes[self.pos..].starts_with(literal) {
            self.pos += literal.len();
            true
        } else {
            false
        }
    }

    fn parse_optional_string(&mut self) -> Result<Option<String>, SplashProtocolError> {
        if self.consume_literal(b"null") {
            return Ok(None);
        }
        self.parse_string().map(Some)
    }

    fn parse_string(&mut self) -> Result<String, SplashProtocolError> {
        if !self.consume_byte(b'"') {
            return Err(SplashProtocolError::MalformedJson(
                "expected string".to_string(),
            ));
        }

        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = *self.bytes.get(self.pos).ok_or_else(|| {
                        SplashProtocolError::MalformedJson("unterminated escape".to_string())
                    })?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let code = self.parse_hex_u16()?;
                            if (0xD800..=0xDBFF).contains(&code) {
                                if !self.consume_literal(b"\\u") {
                                    return Err(SplashProtocolError::MalformedJson(
                                        "missing low surrogate".to_string(),
                                    ));
                                }
                                let low = self.parse_hex_u16()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return Err(SplashProtocolError::MalformedJson(
                                        "invalid low surrogate".to_string(),
                                    ));
                                }
                                let scalar = 0x10000
                                    + (((u32::from(code) - 0xD800) << 10)
                                        | (u32::from(low) - 0xDC00));
                                if let Some(ch) = char::from_u32(scalar) {
                                    out.push(ch);
                                }
                            } else if let Some(ch) = char::from_u32(u32::from(code)) {
                                out.push(ch);
                            } else {
                                return Err(SplashProtocolError::MalformedJson(
                                    "invalid unicode scalar".to_string(),
                                ));
                            }
                        }
                        _ => {
                            return Err(SplashProtocolError::MalformedJson(
                                "unknown escape sequence".to_string(),
                            ));
                        }
                    }
                }
                _ => {
                    let start = self.pos - 1;
                    let ch = std::str::from_utf8(&self.bytes[start..])
                        .map_err(|_| {
                            SplashProtocolError::MalformedJson("invalid UTF-8".to_string())
                        })?
                        .chars()
                        .next()
                        .ok_or_else(|| {
                            SplashProtocolError::MalformedJson("unexpected EOF".to_string())
                        })?;
                    out.push(ch);
                    self.pos = start + ch.len_utf8();
                }
            }
        }

        Err(SplashProtocolError::MalformedJson(
            "unterminated string".to_string(),
        ))
    }

    fn parse_hex_u16(&mut self) -> Result<u16, SplashProtocolError> {
        let slice = self.bytes.get(self.pos..self.pos + 4).ok_or_else(|| {
            SplashProtocolError::MalformedJson("truncated unicode escape".to_string())
        })?;
        let hex = std::str::from_utf8(slice).map_err(|_| {
            SplashProtocolError::MalformedJson("invalid unicode escape".to_string())
        })?;
        self.pos += 4;
        u16::from_str_radix(hex, 16)
            .map_err(|_| SplashProtocolError::MalformedJson("non-hex unicode escape".to_string()))
    }

    fn parse_optional_percent(&mut self) -> Result<Option<u8>, SplashProtocolError> {
        if self.consume_literal(b"null") {
            return Ok(None);
        }
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err(SplashProtocolError::InvalidField {
                field: "percent",
                reason: "expected integer 0..=100 or null".to_string(),
            });
        }
        let raw = std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| {
            SplashProtocolError::InvalidField {
                field: "percent",
                reason: "invalid digits".to_string(),
            }
        })?;
        let value = raw
            .parse::<u16>()
            .map_err(|_| SplashProtocolError::InvalidField {
                field: "percent",
                reason: format!("out of range: {raw}"),
            })?;
        if value > 100 {
            return Err(SplashProtocolError::InvalidField {
                field: "percent",
                reason: format!("percent must be 0..=100, got {value}"),
            });
        }
        Ok(Some(value as u8))
    }

    fn skip_value(&mut self) -> Result<(), SplashProtocolError> {
        self.skip_ws();
        match self.peek() {
            Some(b'"') => {
                let _ = self.parse_string()?;
                Ok(())
            }
            Some(b'{') => {
                self.pos += 1;
                loop {
                    self.skip_ws();
                    if self.consume_byte(b'}') {
                        return Ok(());
                    }
                    let _ = self.parse_string()?;
                    self.skip_ws();
                    if !self.consume_byte(b':') {
                        return Err(SplashProtocolError::MalformedJson(
                            "expected ':' in object".to_string(),
                        ));
                    }
                    self.skip_value()?;
                    self.skip_ws();
                    if self.consume_byte(b',') {
                        continue;
                    }
                    if self.consume_byte(b'}') {
                        return Ok(());
                    }
                    return Err(SplashProtocolError::MalformedJson(
                        "expected ',' or '}' in object".to_string(),
                    ));
                }
            }
            Some(b'[') => {
                self.pos += 1;
                loop {
                    self.skip_ws();
                    if self.consume_byte(b']') {
                        return Ok(());
                    }
                    self.skip_value()?;
                    self.skip_ws();
                    if self.consume_byte(b',') {
                        continue;
                    }
                    if self.consume_byte(b']') {
                        return Ok(());
                    }
                    return Err(SplashProtocolError::MalformedJson(
                        "expected ',' or ']' in array".to_string(),
                    ));
                }
            }
            Some(_) => {
                let start = self.pos;
                while let Some(b) = self.peek() {
                    if matches!(b, b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n') {
                        break;
                    }
                    self.pos += 1;
                }
                if self.pos == start {
                    Err(SplashProtocolError::MalformedJson(
                        "empty literal value".to_string(),
                    ))
                } else {
                    Ok(())
                }
            }
            None => Err(SplashProtocolError::MalformedJson(
                "unexpected EOF".to_string(),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_all_message_variants_including_utf8_and_escapes() {
        let messages = vec![
            SplashMessage::Init {
                title: "Silkroad Online".to_string(),
                subtitle: Some("Linux Runtime".to_string()),
                server: Some("Altın \"İpek\" \\ Şehir".to_string()),
            },
            SplashMessage::Progress {
                stage: "dxvk-downloading".to_string(),
                percent: Some(67),
                message: "DXVK indiriliyor…\nLütfen bekleyin".to_string(),
                detail: Some("14.2 MiB / 21.0 MiB".to_string()),
            },
            SplashMessage::Progress {
                stage: "prefix".to_string(),
                percent: None,
                message: "Prefix hazırlanıyor".to_string(),
                detail: None,
            },
            SplashMessage::Error {
                message: "Wine bulunamadı".to_string(),
            },
            SplashMessage::Done {
                message: Some("Oyun başlatıldı".to_string()),
            },
            SplashMessage::Done { message: None },
        ];

        for msg in messages {
            let line = msg.to_json_line();
            assert!(!line.contains('\n'), "IPC line must be single-line JSON");
            let parsed = SplashMessage::parse_json_line(&line).unwrap();
            assert_eq!(parsed, msg);
        }
    }

    #[test]
    fn ignores_unknown_fields_and_parses_unicode_escapes() {
        let raw = r#"{"type":"progress","stage":"gpu","percent":15,"message":"G\u00fc\u00e7l\u00fc GPU","extra":{"nested":[1,true,null]}}"#;
        let parsed = SplashMessage::parse_json_line(raw).unwrap();
        assert_eq!(
            parsed,
            SplashMessage::Progress {
                stage: "gpu".to_string(),
                percent: Some(15),
                message: "Güçlü GPU".to_string(),
                detail: None,
            }
        );
    }

    #[test]
    fn rejects_invalid_type_percent_and_malformed_json() {
        assert!(matches!(
            SplashMessage::parse_json_line("   "),
            Err(SplashProtocolError::EmptyMessage)
        ));
        assert!(matches!(
            SplashMessage::parse_json_line(r#"{"type":"bogus"}"#),
            Err(SplashProtocolError::UnknownType(_))
        ));
        assert!(matches!(
            SplashMessage::parse_json_line(
                r#"{"type":"progress","stage":"dl","percent":101,"message":"oops"}"#
            ),
            Err(SplashProtocolError::InvalidField {
                field: "percent",
                ..
            })
        ));
        assert!(matches!(
            SplashMessage::parse_json_line(
                r#"{"type":"progress","stage":"dl","percent":-1,"message":"oops"}"#
            ),
            Err(SplashProtocolError::InvalidField {
                field: "percent",
                ..
            })
        ));
        assert!(matches!(
            SplashMessage::parse_json_line(r#"{"type":"init"}"#),
            Err(SplashProtocolError::MissingField("title"))
        ));
        assert!(matches!(
            SplashMessage::parse_json_line(r#"{"type":"done"} trailing"#),
            Err(SplashProtocolError::MalformedJson(_))
        ));
    }

    #[test]
    fn write_splash_message_appends_newline() {
        let mut buf = Vec::new();
        let msg = SplashMessage::Done {
            message: Some("ok".to_string()),
        };
        write_splash_message(&mut buf, &msg).unwrap();
        let text = String::from_utf8(buf).unwrap();
        assert!(text.ends_with('\n'));
        assert_eq!(SplashMessage::parse_json_line(&text).unwrap(), msg);
    }

    #[test]
    fn detects_display_server_and_respects_no_splash() {
        let empty = BTreeMap::new();
        assert!(!has_display_server(&empty));
        assert!(!should_enable_splash(&empty, false));

        let mut x11 = BTreeMap::new();
        x11.insert("DISPLAY".to_string(), ":0".to_string());
        assert!(has_display_server(&x11));
        assert!(should_enable_splash(&x11, false));
        assert!(!should_enable_splash(&x11, true));

        let mut wayland = BTreeMap::new();
        wayland.insert("WAYLAND_DISPLAY".to_string(), "wayland-0".to_string());
        assert!(has_display_server(&wayland));
        assert!(should_enable_splash(&wayland, false));
        assert!(!should_enable_splash(&wayland, true));

        let mut blank = BTreeMap::new();
        blank.insert("DISPLAY".to_string(), "   ".to_string());
        assert!(!has_display_server(&blank));
    }
}
